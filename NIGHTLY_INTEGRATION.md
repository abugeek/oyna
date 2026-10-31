# Overnight integration — 23 October 2026

This document records the overnight cross-platform integration work on branch
`integration/ios-nightly`. It is the branch that contains the Windows/Android
work plus the completed iOS/macOS feature branch.

**Current state:** the original integration is on `master` at `75aa2bf`,
tagged `verified-cross-platform-nightly-2026-10-23-final`. The follow-up
Windows pinned TLS pairing and viewer media work is tagged
`verified-cross-platform-nightly-2026-10-23-pairing`. Round 2 (host
concurrency, A/V sync, and authenticated OYN2 UDP) is tagged
`verified-cross-platform-nightly-2026-10-23-authudp`. The real Android and
iPhone hardware pass is tagged `verified-real-hardware-2026-10-23`. The iOS
simulator suite passed 9/9, and the Windows/Android checks below passed.

## Final 2.4 GHz integration — 25 October 2026

The final code is the merge tip of `wip/agent-fixes-20261024` (including
`243e3dd`), merged into `master` and tagged
`verified-real-hardware-2026-10-25`. This section supersedes the earlier
transport notes below.

- **Android 2.4 GHz:** OYN2 UDP is the default on every band, with TLS 1.3 +
  AES-GCM, whole-frame NACK/FEC repair, SurfaceView, low-latency MediaCodec and
  an adaptive playout clock. Honor TFY-LX1 at 2462 MHz, RSSI -49..-62 dBm,
  96 Mbps: Bluetooth off 60/60 fps, barcode probe p50/p95 38/49 ms, 0 audio
  drops; Bluetooth on 60/56 fps, 112/199 ms, 0 audio drops. The remaining
  hitches are Bluetooth/Wi-Fi coexistence, not transport capacity.
- **iOS:** iPhone 15 Pro Max against the macOS host over pinned TLS 1.3 +
  AES-GCM UDP: 1,138 frames in the final smoke, `TLS 1.3 + AES-GCM UDP`, no
  fallback. The iOS simulator suite passes 9/9.
- **Audio:** negotiated Opus over OYN2 UDP is decoded on Android and iOS;
  final Android runs had 0 dropped audio packets. PCM remains the fallback.
- **Checks:** Rust pairing 5/5, transport 92/92, Windows host 22/22, Tauri
  19/19, Apple core 30/30, iOS simulator 9/9, Android build + unit tests, UI
  typecheck/lint/production build, clippy `-D warnings`, fmt, and the WGC
  two-session smoke all pass. Real Android and iPhone hardware were exercised
  after the final rebuild.
- Details: [`docs/verification/android-2.4ghz.md`](docs/verification/android-2.4ghz.md),
  [`docs/verification/opus-remaining-peers.md`](docs/verification/opus-remaining-peers.md),
  and [`docs/verification/ios-windows-host-video.md`](docs/verification/ios-windows-host-video.md).

## P1 follow-up — 24 October 2026

This pass closes the remaining cross-platform correctness items from the 23
October list. It is code-complete and covered by Rust/Android builds and unit
tests; the physical controller pass over the 2.4 GHz Wi-Fi UDP session still
requires the real controller and phone.

- **iOS input space.** iOS now parses the ACK's `point_width`, `point_height`,
  and `input_space` byte instead of assuming the encoded video size. Windows
  ACKs desktop points (`input_space=1`); macOS ACKs video pixels
  (`input_space=0`). Touch, tap-to-click, trackpad deltas, and scroll all map
  through the advertised input space, so an iPhone streaming a 4K desktop at
  720p clicks the correct point. Video letterboxing still uses the encoded size.
- **Input coalescing.** Both clients keep absolute pointer moves coalesced to
  the newest position. Android also accumulates relative left-stick motion and
  right-stick wheel deltas, so holding a stick through a TCP retransmission
  burst produces the same total movement rather than replaying a queue of stale
  packets. Keys, button transitions, clipboard, NACK, and feedback packets keep
  their order.
- **Resolution ladder.** The shared ABR controller now recommends 100%, 75%,
  and 50% encoder rungs (720p -> 540p -> 360p for a 720p session). It drops a
  rung after two sustained-stress reports and climbs back only after ten clean
  reports and ten seconds. macOS restarts capture/encode at the new size while
  preserving the TCP and UDP sockets. Windows rebuilds the NVENC session in the
  capture thread and reuses the last captured texture, so a static desktop does
  not go black during the restart. This applies to DXGI, the default path; the
  WGC compatibility worker (which now gets a fresh process per session) still
  uses its initial encoder for the life of that worker.
- **Faster recovery.** ABR increases 5% every 250 ms after clean reports.
  Bitrate drops and resolution changes force an IDR. Android detects a dead UDP
  path after three seconds of missing heartbeats (down from five). iOS asks for
  a keyframe after one second without video and reconnects after six seconds on
  legacy hosts; heartbeat-capable hosts use datagram liveness so a static screen
  does not reconnect.
- **Checks.** `oyna-transport` 51/51, `oyna-windows-host` 9/9
  (keyboard integration ignored), `cargo clippy -D warnings` clean for both
  crates, `cargo fmt --check` clean, and Android
  `:app:compileDebugKotlin` successful. New iOS core tests cover ACK input
  spaces and move coalescing; run them on macOS with
  `swift test --package-path apple-client-core`.

## P2 capture and measurement - 24 October 2026

This pass closes the code-side P2 items. The only remaining P2 task is the
physical camera/audio run itself; the recording and analysis tooling is now in
the repository.

- **Restartable WGC.** `OYNA_WGC_CAPTURE=1` no longer becomes DXGI after the
  first session. Each WGC session runs in a short-lived child process
  (`oyna-win-host --wgc-worker ...`) with a framed loopback channel
  carrying encoded access units and host timestamps. A WinRT teardown fault can
  only kill that worker; the next client gets a fresh process. The parent falls
  back to DXGI only if the worker cannot be spawned. `host_monotonic_us` now
  uses QPC, whose origin is shared by all processes on the machine, so audio,
  video, and worker timestamps remain on one PTS timeline. The child's stdout is
  discarded because the NVENC wrapper prints lifecycle messages there on drop;
  a shared stdout frame pipe would be corrupted.
- **Capture format.** HDR/10-bit remains intentionally out of scope for this
  pass; DXGI and the WGC compatibility worker still capture SDR BGRA8. No
  color-pipeline claim is made.
- **UDP handshake regressions.** Windows ACKs are tested for the UDP sender
  source-port field, the Windows viewer parses that field and punches it from
  the same socket that receives media, and the Android/macOS path keeps its
  existing punch. A transport test holds the sender's advertised local port
  stable across a punch and frame send.
- **Timing cannot race the ACK.** The Windows host arms timing packets only
  after the hello ACK is queued, with a regression test that proves an unarmed
  sink emits video but no timing packet. macOS already had the equivalent
  `ready` gate.
- **p95 latency and loss overlay.** The stream viewer now has a compact
  on-video HUD with a p95 pipe estimate (host capture-to-receipt plus client
  receive-to-draw), p95 receive-to-draw, aggregate loss, p95 per-report loss,
  and p95 RTT/transit/encode. Rust keeps 256-sample latency windows and 64
  loss-report samples.
- **External-camera probe.** `scripts/latency-flash.ps1` now has an optional
  synchronized click and CSV event log. `scripts/measure-latency.py` detects
  host/client flash rising edges in one high-frame-rate recording, reports
  glass-to-glass p50/p95/max, and reports A/V skew from the click onsets.
  `docs/verification/latency-and-fuzz.md` contains the setup and acceptance
  procedure. This is the required objective measurement path instead of
  inferring latency from logs.
- **Fuzzing and device smoke tests.** `fuzz/` contains cargo-fuzz targets for
  the OYN2 packet parser, AES-GCM media-open path, and receiver/FEC/NACK state.
  `scripts/smoke-real-device.ps1` drives an Android phone through adb and checks
  the handshake, UDP receiver, codec configure, and decode evidence;
  `scripts/smoke-ios-real-device.sh` does the equivalent for a real iPhone and
  copies its metrics JSON back for verification.
- **Local WGC evidence.** On the RTX 5070 development host,
  `scripts/smoke-wgc-restart.ps1` ran two consecutive 1280x720@30 WGC
  handshakes, each with a valid ACK and a delivered video packet. The parent
  logged two fresh worker starts and zero worker-pipe failures. This is the
  first two-session WGC pass since the one-shot workaround.
- **Checks.** `oyna-transport` 52/52,
  `oyna-windows-host` 14/14 (keyboard integration ignored),
  `oyna-tauri` 13/13, the workspace suite passed, both Rust crates are
  clippy-clean with `-D warnings`, `cargo fmt --check` is clean, and the UI
  typecheck/lint passed. The external-camera measurement and the real
  Android/iPhone smoke runs still require the physical hardware and are the
  remaining P2 evidence items.

## Integration verification - 24 October 2026

This pass re-ran the agent changes on the integration worktree and exercised the
Android-to-macOS path on real hardware.

- **Automated.** `oyna-transport` 52/52, `oyna-windows-host`
  14/14, `cargo clippy --workspace --all-targets -- -D warnings` clean,
  `cargo fmt --all -- --check` clean, Android `:app:assembleDebug` successful,
  `apple-client-core` 20/20, the iOS simulator suite 9/9, the macOS host build
  successful, and `scripts/smoke-wgc-restart.ps1` passed two consecutive WGC
  sessions with zero worker-pipe failures.
- **Wi-Fi UDP and heartbeat.** The real Android phone connected to the macOS
  host with `heartbeat=true`; a static desktop stayed on `UDP/OYN2` without a
  false TCP fallback. Disabling and re-enabling Wi-Fi triggered
  `default network changed`, a fresh UDP port/session, and a successful
  reconnect. The three-failure TCP fallback was not forced on hardware.
- **Input geometry during ABR.** The macOS ABR restart initially rebuilt the
  input injector at the reduced capture size, which would have compressed
  absolute and relative pointer coordinates after a 75%/50% rung. The host now
  preserves the geometry advertised in the ACK and only changes capture/encode
  size. The Android overflow counter was also corrected to count actual
  `DROP_OLDEST` evictions.
- **2.4 GHz video loss (initial integration, superseded 25 October).** On the
  Honor 9X at `2462 MHz`, RSSI around -59 dBm, the first integration completed
  only 14-23 of the host's 30 fps at 720p30 over UDP; TCP decoded 300 frames in
  5.4 seconds at 720p60 (about 55 fps). That pass therefore preferred TCP on
  2.4 GHz. The final transport/decoder pass replaced that preference: UDP is
  now the default on every band, with whole-frame NACK/FEC repair, SurfaceView,
  low-latency MediaCodec, and an adaptive playout clock. TCP remains the
  fallback only when UDP is blocked or collapses.
- **Audio on macOS under load.** With a 50 fps moving desktop, video remained
  clean but Android reported `played=1400 dropped=146 (8.95%) overflow=146`.
  The Windows sample-count PTS/capture queue fix is covered by unit tests but
  was not run on Windows hardware here; macOS still needs an equivalent audio
  queue/timestamp pass or Opus/UDP audio to reach the under-1% target.
- **iOS liveness.** UDP datagrams now count toward iOS packet liveness, and
  heartbeat-capable hosts use datagram liveness instead of the six-second
  video watchdog, so a static screen does not force a reconnect.
- **Still physical (initial pass; video/audio later resolved).** The controller
  pass over 2.4 GHz Wi-Fi was still outstanding at this point. The real iPhone
  and Android video/audio runs were completed in the final 25 October pass.

## Follow-up: Windows pinned TLS pairing and viewer media

This pass closed the Windows-only gaps that did not need physical hardware:

- Added the shared `oyna-pairing` crate. It mirrors the macOS pinned TLS
  1.3 + `OPA1` design: the Base64 pairing code is exactly 64 bytes (a SHA-256
  certificate fingerprint followed by a 256-bit client token), clients pin the
  leaf certificate, and the token is checked before any OYN1 bytes flow.
- The Windows host accepts `--pairing-key-file <path>`. It creates
  `<path>.identity/` (`host.cert.der`, `private-key.der`) on first use, prints
  the pairing code and fingerprint, accepts only TLS 1.3, and forces paired
  media onto TLS or authenticated OYN2. Legacy OYN2 stays plaintext; paired
  OYN2 datagrams are AES-GCM sealed.
- Pairing stays opt-in: the Windows host remains in trusted-LAN Compatibility
  mode unless `--pairing-key-file` is supplied. Legacy TCP and UDP behavior is
  unchanged.
- Bonjour TXT records now carry `security=pinned-tls13|legacy`, `paired`,
  `features=audio,clipboard,displays`, `path`, and `transport=tcp|udp`;
  `OynaHost` parses them for discovery.
- The Windows viewer gained a pairing field (in-memory only), TLS transport
  labels, host capability parsing, explicit clipboard fetch/copy/send buttons,
  and Web Audio playback scheduled against the video PTS playout clock. Late
  audio (over 80 ms) is dropped; the queue is bounded.
- The TCP reader now forwards OYN1 types 12-15 to the webview as message kinds
  2-5 even when video uses OYN2/UDP, which makes audio and clipboard work in
  legacy UDP sessions too.
- Android gained `PairingKey.kt`, pinned TLS 1.3 + `OPA1`, a `TLS` / `TLS ON`
  button with paste/apply/clear dialog, and intent extras `pairing` or
  `pairingCode`. The code is held in memory only and is never persisted.
  Paired Android sessions use TLS or authenticated OYN2.

### Round 2: host concurrency, A/V sync, authenticated UDP

- The Windows host now accepts connections concurrently. Only one session owns
  capture/encode; a second client receives protocol ACK status 1 ("host already
  streaming") instead of hanging in the TCP backlog. A guard releases the
  single-session slot on every exit path.
- Windows capture defaults to DXGI Desktop Duplication at all frame rates.
  WGC is still available with `OYNA_WGC_CAPTURE=1`, but its WinRT teardown
  faulted when a second session started in the same process.
- Audio and video now share one session PTS epoch on Windows. The viewer,
  Android, and iOS schedule audio against the video playout timeline with
  bounded queues, silence fill, and late-packet dropping.
- Paired OYN2 is authenticated and encrypted with AES-256-GCM. The key is
  derived from the pairing token with HKDF-SHA256; each datagram carries a
  sender counter, the OYN2 header and counter are AEAD associated data, and the
  receiver enforces a 128-packet replay window. Legacy OYN2 remains plaintext.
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
host over pinned TLS 1.3 + AES-GCM OYN2 UDP at 1280x720@60 H.264. The Mac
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
`UDP/OYN2` for the full check instead of switching to TCP. A startup race in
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
- **Legacy regression check (unpaired):** Windows viewer over OYN2/UDP decoded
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
- **Tests:** `oyna-pairing` 5/5; transport 47/47 (including AES-GCM
  tamper/replay tests); workspace tests excluding Tauri passed; Tauri 9/9;
  `cargo fmt --check` clean; UI typecheck and lint clean; Android
  `:app:assembleDebug` successful; iOS simulator suite 9/9.

## What was integrated

- Merged `origin/codex/ios-client-upgrades` into the Windows/Android line.
  The only conflict was `scripts/mock-oyn1-host.py`; the enhanced iOS mock
  (audio/clipboard/capabilities/OYN2 and `--codec`) was retained.
- Preserved the Windows NVENC host, Windows viewer, Kotlin/AGP Android work,
  and the iOS SwiftUI/VideoToolbox client in one branch.
- Fixed an iOS reconnect UX bug: a stale "host stopped responding" notice was
  not cleared when a reconnect succeeded.

## Cross-platform host features added

### Windows NVENC host (`crates/windows-host`)

- OYN1 capabilities packet (type 12), requested immediately and via control 20.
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
- OYN2/UDP through the existing Rust FEC/reorder receiver:
  - optional `android-jni` feature and JNI bridge in
    `crates/oyna-transport/src/android_jni.rs`;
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
- Clipboard fetch returned 26 bytes (`Oyna mock clipboard`) and copied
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
- OYN2 UDP hello was accepted (`flags=2`, `transport=1`), then the emulator
  NAT fallback reconnected over TCP; the fallback path decoded normally.

### Build/test result

- `cargo test -p oyna-transport`: **48 passed**.
- `cargo test -p oyna-windows-host`: **5 passed**, keyboard integration
  ignored (requires an interactive desktop).
- `cargo check --workspace --exclude oyna-tauri`: clean.
- `cargo check -p oyna-tauri`: clean.
- `cargo fmt --all -- --check`: clean.
- Android `:app:assembleDebug`: **successful**.
- iOS generic simulator build: **BUILD SUCCEEDED**.
- `cargo ndk` built `liboyna_transport.so` for `x86_64` and
  `arm64-v8a`.

## Remaining gaps

1. **Objective A/V sync and glass-to-glass latency.** The barcode probe now
   measures host-draw-to-phone-surface (38/49 ms p50/p95, Bluetooth off); the
   external-camera glass-to-glass procedure remains optional.
2. **Controller polling re-test.** The final Android build uses a 60 Hz held-
   button/axis loop; the physical controller pass over 2.4 GHz remains the
   optional hardware check. Mouse input is verified.
3. **Windows adaptive encoder bitrate.** The NVENC rebuild path is implemented
   and unit-covered, but a sustained 2.4 GHz stress run on Windows hardware is
   still needed to confirm the bitrate/resolution ladder and static-texture
   reuse.
4. **HDR and 10-bit capture.** Windows capture is still SDR BGRA8.
5. **WGC backend.** DXGI remains the default. The two-session worker restart
   smoke passed on the RTX 5070 host; WGC remains opt-in and needs a final
   real-session check on the target machine.
6. **Android to macOS Wi-Fi UDP.** Resolved on the real phone and access point:
   the host advertises its sender UDP port in the ACK, Android punches from the
   same socket, and the session stays on UDP even when the screen is static. USB
   `adb reverse` remains useful for a zero-configuration fallback.
7. **Audio on the macOS / 2.4 GHz path (resolved 25 October).** Opus over OYN2
   UDP and the final macOS/Android audio clock work replaced PCM on this path;
   the final Bluetooth-off and Bluetooth-on runs reported 0 dropped audio
   packets. See `docs/verification/android-2.4ghz.md`.
8. **Physical-device pass (resolved 25 October).** Real Android and iPhone
   video/audio runs passed over UDP. The controller-over-Bluetooth pass remains
   the only optional hardware check.

## Reproduce the main checks

```powershell
# Windows
cargo test -p oyna-pairing
cargo test -p oyna-transport
cargo test -p oyna-windows-host
cargo test -p oyna-tauri
cargo check --workspace --exclude oyna-tauri
cargo fmt --all -- --check

# Pinned TLS host: first run creates the identity beside the key file and
# prints the Base64 code. Paste that code into the viewer Pairing field.
$key = "$env:TEMP\oyna-pairing.key"
.\target\debug\oyna-win-host.exe --port 5901 --pairing-key-file $key
Get-Content $key

# WGC compatibility sessions use a fresh worker process:
$env:OYNA_WGC_CAPTURE="1"
.\target\debug\oyna-win-host.exe --port 5901 --fps 30 --bitrate 6000
# Automated two-session restart regression:
.\scripts\smoke-wgc-restart.ps1

# Objective camera probe and device smoke:
.\scripts\latency-flash.ps1 -IntervalMs 500 -Beep
python scripts\measure-latency.py capture.mp4 --fps 240
.\scripts\smoke-real-device.ps1 -HostAddress 192.168.1.5 -AndroidSerial TFY-LX1

# OYN2 parser/crypto fuzzing (nightly + cargo-fuzz):
cargo +nightly fuzz run packet
cargo +nightly fuzz run crypto
cargo +nightly fuzz run receiver

# Android native OYN2 + APK
.\android-client\build-native.ps1
cd android-client
$env:ANDROID_HOME="$env:LOCALAPPDATA\Android\Sdk"
.\gradlew.bat :app:assembleDebug
```

```bash
# macOS/iOS
cd ~/projects/oyna-nightly
bash docs/ios-client/build.sh
bash macos-host/build.sh
bash docs/ios-client/test-mock.sh <SIMULATOR_UDID>
```
