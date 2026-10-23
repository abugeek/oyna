# Overnight integration — 23 October 2026

This document records the overnight cross-platform integration work on branch
`integration/ios-nightly`. It is the branch that contains the Windows/Android
work plus the completed iOS/macOS feature branch.

**Current state:** the original integration is on `master` at `75aa2bf`,
tagged `verified-cross-platform-nightly-2026-10-23-final`. The follow-up
Windows pinned TLS pairing and viewer media work is tagged
`verified-cross-platform-nightly-2026-10-23-pairing`. Round 2 (host
concurrency, A/V sync, and authenticated OPV2 UDP) is tagged
`verified-cross-platform-nightly-2026-10-23-authudp`. The real Android and
iPhone hardware pass is tagged `verified-real-hardware-2026-10-23`. The iOS
simulator suite passed 9/9, and the Windows/Android checks below passed.

## Follow-up: Windows pinned TLS pairing and viewer media

This pass closed the Windows-only gaps that did not need physical hardware:

- Added the shared `orchardpane-pairing` crate. It mirrors the macOS pinned TLS
  1.3 + `OPA1` design: the Base64 pairing code is exactly 64 bytes (a SHA-256
  certificate fingerprint followed by a 256-bit client token), clients pin the
  leaf certificate, and the token is checked before any OPV1 bytes flow.
- The Windows host accepts `--pairing-key-file <path>`. It creates
  `<path>.identity/` (`host.cert.der`, `private-key.der`) on first use, prints
  the pairing code and fingerprint, accepts only TLS 1.3, and forces paired
  media onto TLS or authenticated OPV2. Legacy OPV2 stays plaintext; paired
  OPV2 datagrams are AES-GCM sealed.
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
  Paired Android sessions use TLS or authenticated OPV2.

### Round 2: host concurrency, A/V sync, authenticated UDP

- The Windows host now accepts connections concurrently. Only one session owns
  capture/encode; a second client receives protocol ACK status 1 ("host already
  streaming") instead of hanging in the TCP backlog. A guard releases the
  single-session slot on every exit path.
- Windows capture defaults to DXGI Desktop Duplication at all frame rates.
  WGC is still available with `ORCHARD_WGC_CAPTURE=1`, but its WinRT teardown
  faulted when a second session started in the same process.
- Audio and video now share one session PTS epoch on Windows. The viewer,
  Android, and iOS schedule audio against the video playout timeline with
  bounded queues, silence fill, and late-packet dropping.
- Paired OPV2 is authenticated and encrypted with AES-256-GCM. The key is
  derived from the pairing token with HKDF-SHA256; each datagram carries a
  sender counter, the OPV2 header and counter are AEAD associated data, and the
  receiver enforces a 128-packet replay window. Legacy OPV2 remains plaintext.
- Authenticated sender/receiver support is exposed through the Rust sender API,
  C FFI (`opv2_sender_new_authenticated`, `opv2_receiver_new_authenticated`),
  and Android JNI. iOS uses the same Rust receiver through its C header.

### Round 3: real Android hardware and weak Wi-Fi

The real phone is an Honor 9X (`TFY-LX1`, Android 13) on the 2.4 GHz
`abu_home` network. It has **no usable 5 GHz or USB path**, so the stream has to
work over 802.11n: negotiated link speed 96 Mbps, RSSI about −48 dBm, and a
measured **~55% transmit retry rate**.

- **Host capture cadence fix.** DXGI delivered roughly 70 new frames per second,
  while the encoder deadline was 60 fps. Every new frame arrived just under the
  16.7 ms deadline and was skipped, so NVENC re-encoded one stale texture
  forever. The capture loop now refreshes the encoder input before the deadline
  check and paces the GPU copy separately from the 60 fps encode cadence. This
  removed the 10–50 second frozen-frame behavior.
- **Codec choice.** HEVC at 1080p60 fell to roughly 10–25 decoded fps on this
  phone and built a multi-second backlog. H.264 now defaults on Android; HEVC
  remains available with `--ez h264 false`.
- **Weak-network profile.** 20 Mbps and 8 Mbps UDP produced block corruption;
  6 Mbps UDP is clean and stable. Android now requests 6 Mbps, and the host
  honors the client's **1280×720** request instead of always encoding the full
  monitor. The video is GPU-scaled and the protocol reports separate point
  dimensions, so mouse/touch still map to the full 1920×1080 desktop. Center
  and left-edge coordinate checks matched exactly.
- **Interactive queue.** The sender queue was reduced from 8 to 4 frames, and
  the capture loop copies at about 80 Hz instead of every 300 Hz desktop frame.
  The queue now evicts its oldest video frame under backpressure so a slow
  Wi-Fi burst cannot replay a stale backlog; the resulting frame-id gap asks
  the receiver for a fresh keyframe.
- **Observed result.** 1280×720@60 H.264 over TLS 1.3 + AES-GCM UDP at 6 Mbps,
  roughly 0.3–0.8 s behind the Windows clock, with zero dropped audio packets in
  the checked session. Rapid random drawing is usable, though sudden
  full-screen motion still exposes the 2.4 GHz radio retry limit.

**Remaining for this round:** real iPhone 15 Pro Max validation against the
macOS host, and real-device paired UDP on that path. A future transport pass
can add drop-oldest frame recovery, an automatic 720p/540p bitrate ladder, and
a TCP fallback for sufficiently bad 2.4 GHz links; WebRTC/SRT would be a larger
rewrite.

**Round 3 real-iPhone result:** the iPhone 15 Pro Max connected to the macOS
host over pinned TLS 1.3 + AES-GCM OPV2 UDP at 1280x720@60 H.264. The Mac
paired listener proxies TLS through loopback, so the backend originally saw
127.0.0.1 as the UDP peer and sent datagrams to itself. The proxy now forwards
the real client IPv4 address in an `OPIP` preamble, the backend consumes it
only when present, and the host reports `UDP peer 192.168.1.8`. The iPhone
showed `TLS 1.3 + AES-GCM UDP`, RTT 7 ms, 60 decoded frames, and audio 1834
played / 1 dropped. The iOS connection form now exposes UDP for paired
sessions, and tapping or dragging the remote view dismisses the keyboard.

**Round 3 macOS/Android input result:** the Android phone was connected to the
Mac mini through USB with `adb reverse` (TCP media) for controller testing.
The Mac host lacked relative-pointer handling; it now consumes the signed
relative mouse action, applies button transitions, and forwards wheel deltas,
so the Switch Pro's left stick moves the pointer and the right stick scrolls.
Absolute pointer events now carry an explicit `input_space` byte in the ACK:
Windows uses desktop points, macOS uses video pixels. The Mac capture queue was
reduced from 8 to 3, and the Android playout startup delay from 80 ms to 35 ms;
the observed Android target lag fell to roughly 32–49 ms.

**Round 3 Wi-Fi UDP result:** Android now connects to macOS over untethered
Wi-Fi UDP. The Mac host advertises the sender's local UDP port in the ACK and
the phone sends a punch datagram from its media socket before receiving.
Android also keeps the UDP session alive when the remote screen is static; the
fallback now waits for no datagrams rather than no complete frames. The phone
received 1200-byte AES-GCM datagrams, completed video frames, and stayed on
`UDP/OPV2` for the full check instead of switching to TCP. A startup race in
which a timing packet could overtake the hello ACK was fixed at the same time.

### Round 2 evidence

- **Windows viewer ↔ Windows pinned-TLS host:** negotiated `transport=tls`,
  H.264 2560x1440@60, WebCodecs first frame, capabilities `audio, clipboard`,
  and audio stats `1520 played / 0 dropped`.
- **Windows clipboard round trip:** Send delivered 29 bytes to the host
  (`clipboard updated bytes=29`); Fetch returned 30 characters; Copy to PC
  restored the exact host text locally.
- **Android emulator ↔ Windows pinned-TLS host:** logs showed
  `OPA1 pairing authenticated`, H.264 2560x1440@60 decoded continuously, and
  the UI showed `TLS ON` with `TLS/TCP media` (the Round 2 run later negotiated
  authenticated TLS+UDP).
- **Wrong Android pairing code:** rejected locally with
  `CertificateException: pairing certificate pin mismatch`; the host logged
  `received fatal alert: CertificateUnknown`. The viewer never downgraded to
  plaintext.
- **Legacy regression check (unpaired):** Windows viewer over OPV2/UDP decoded
  2560x1440@60 while audio arrived over TCP (`559 played / 0 dropped`);
  Android unpaired over TCP decoded H.264 2560x1440@60 with the same
  capabilities.
- **Busy rejection:** a first TCP client held the only session slot; a second
  client received ACK kind 2 / status 1 and the host logged
  `host already has an active session; rejecting second client`.
- **Windows viewer ↔ Windows paired UDP:** `transport=tls+udp`, H.264
  2560x1440@60, 60 decoded, audio `608 played / 0 dropped`, and the host stayed
  alive. Datagrams are AES-GCM sealed; the plaintext path is rejected by
  `Receiver::with_token`.
- **iOS simulator ↔ macOS paired UDP:** metrics reported
  `TLS 1.3 + AES-GCM UDP`, 1021 frames, 1012 audio buffers with 1002 played and
  5 dropped.
- **Android authenticated receiver:** UDP was requested with a pairing token,
  the JNI receiver started, and the emulator NAT fallback reconnected over
  TLS/TCP without crashing the host. Two back-to-back sessions with the new
  DXGI default decoded H.264 2560x1440@60 and kept audio at `400 played / 0
  dropped`.
- **Tests:** `orchardpane-pairing` 5/5; transport 47/47 (including AES-GCM
  tamper/replay tests); workspace tests excluding Tauri passed; Tauri 9/9;
  `cargo fmt --check` clean; UI typecheck and lint clean; Android
  `:app:assembleDebug` successful; iOS simulator suite 9/9.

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

- `cargo test -p orchardpane-transport`: **48 passed**.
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

1. **Objective A/V sync and glass-to-glass latency.** Windows, Android, and iOS
   schedule audio on the shared video PTS timeline, but sync and capture-to-
   display latency were judged from logs and clock screenshots rather than an
   external camera/audio probe.
2. **Controller polling re-test.** The final Android build uses a 60 Hz held-
   button/axis loop, but the left-stick hold path has not been re-verified on
   the physical controller since that change. Mouse input is verified.
3. **Windows adaptive encoder bitrate.** The macOS host reconfigures
   VideoToolbox from receiver reports. The Windows NVENC wrapper cannot
   reconfigure a live encoder, so Windows keeps the selected 6 Mbps target and
   relies on the sender's newest-frame queue instead of an encoder ladder.
4. **HDR and 10-bit capture.** Windows capture is still SDR BGRA8.
5. **WGC backend.** DXGI remains the default. WGC is now one-shot per process:
   the first `ORCHARD_WGC_CAPTURE=1` session uses WGC, and later sessions fall
   back to DXGI to avoid the WinRT teardown fault.
6. **Android to macOS Wi-Fi UDP.** Resolved on the real phone and access point:
   the host advertises its sender UDP port in the ACK, Android punches from the
   same socket, and the session stays on UDP even when the screen is static. USB
   `adb reverse` remains useful for a zero-configuration fallback.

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
