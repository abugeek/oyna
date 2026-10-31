# Oyna for iPhone and iPad

Native SwiftUI remote desktop client with VideoToolbox H.264/HEVC/AV1 decoding.
Requires iOS 27+, Xcode 27 / Swift 6.4, XcodeGen, and Rust. It shares OYN1,
Annex-B parsing, geometry, and input messages with the macOS Swift spike and
uses the repository's existing Rust OYN2 receiver. No third-party Swift frameworks.

## Features

- Connection timeout, video watchdog, bounded queues, keyframe recovery,
  automatic reconnect with capped backoff, and foreground resume. A rejected
  codec steps down AV1 -> HEVC -> H.264; authentication failures never
  downgrade to plaintext.
- Tap, drag, hold to right-click, two-finger scrolling, pinch zoom/pan,
  trackpad mode, drag lock, accessible click/scroll actions, software and hardware
  keyboard input, landscape, and full screen. Held input is released on exit.
- Paired TLS connections with a pinned certificate and secret client token;
  pairing credentials are stored in Keychain, separate from saved settings.
- Saved hosts and quality settings, Bonjour discovery, and remembered display.
  The quality view sets 720p/1080p/1440p, 30/60/90 plus the display's maximum
  frame rate, bitrate ceiling, CQ preset, and codec.
- Observed decoded fps, received bitrate, RTT, decode time, recovery count,
  adaptive local bitrate, and low-power/thermal response. Network ABR belongs to
  the host; the client controller lowers bitrate only for decode or thermal
  pressure. Supporting hosts reduce capture to at most 30 fps while constrained.
- AV1 is a manual choice. The client builds the `av1C` description from the
  sequence-header OBU in the first keyframe and sends the temporal unit's OBUs
  directly to VideoToolbox. It requires an A17 Pro / M3-class decoder; on older
  hardware the session fails with the VideoToolbox error. AV1 is never selected
  by automatic quality. Verified on an iPad Air 11-inch (M3) at 720p60 TCP and
  1440p60 UDP, and on an iPhone 15 Pro Max (A17 Pro) at 720p60 TCP. AV1 over
  lossy UDP needs a targeted single-drop recovery test; prefer TCP when
  reliability matters.
- Stereo host audio scheduled on the shared video PTS playout clock, with a
  bounded queue, mute, explicit text clipboard transfer in both directions, and
  display switching on capable hosts.
- OYN2 UDP with FEC, reordering, NACKs, and feedback, including AES-256-GCM
  authenticated datagrams in paired mode and unencrypted legacy mode.

## Host compatibility and pairing

The upgraded **macOS host** supplies pairing, audio, clipboard, and display
selection. The updated **Windows NVENC host** supplies audio, clipboard, and a
single display. Both hosts pair a device by comparing a six-digit code and a
four-slot emblem: start pairing on the host, choose **Pair with this host** in
the app, and confirm that both screens match. Without a device store the hosts
fall back to trusted-LAN Compatibility mode; unavailable features are omitted
from the viewer menu, and Compatibility traffic (including input and clipboard
if offered) is unencrypted.

Build the macOS host, then start it with a device store and an open offer:

```sh
bash macos-host/build.sh
macos-host/.build/release/oyna-host --port 5901 --show-cursor \
  --name 'My Mac' --device-dir "$HOME/Library/Application Support/Oyna/device" \
  --pair-device
```

The host keeps its identity and the trusted-device group in `--device-dir`.
Pairing on the host requires macOS 15+; legacy hosting still supports macOS
13+. Revoking a device from the host, or from the desktop sharing panel, removes
it from the group; it must pair again.

The macOS host's `--pairing-key-file` mode is the old long-code path (`OPA1`).
The iOS app upgrades a long code with `OPA2`, so use `--device-dir` with the iOS
app or a host that understands `OPA2` (the Windows and Android hosts). The
desktop viewers still accept `--pairing-key-file`.

Paired OYN2 media is authenticated and encrypted with AES-256-GCM, using keys
derived from the TLS exporter for device sessions (or from the pairing token for
legacy long-code sessions). Each datagram carries a sender counter; the header
and counter are authenticated, and the receiver enforces a replay window.
Legacy Compatibility mode keeps plaintext OYN2 for older hosts.

## Simulator

```sh
bash docs/ios-client/build.sh
xcrun simctl list devices available
xcrun simctl boot SIMULATOR_ID
xcrun simctl bootstatus SIMULATOR_ID -b
xcrun simctl install SIMULATOR_ID docs/ios-client/.build/Build/Products/Debug-iphonesimulator/OynaMobile.app
xcrun simctl launch SIMULATOR_ID dev.oyna.mobile
```

Open `OynaMobile.xcodeproj` to run/debug in Xcode. Keep simulator signing
**enabled**: the app needs its simulated application identifier for Keychain.
The transport build produces arm64 device and universal arm64/x86_64 simulator
libraries. Regenerate the project with `xcodegen generate --spec docs/ios-client/project.yml`
after changing the source layout or project settings.

## Mock tests

The harness builds the app/host, generates real VideoToolbox test clips, starts
isolated fixtures, imports a temporary credential, tests, and stops its fixtures.
It requires free TCP ports 15901–15905, 15907, and 15909.

```sh
bash docs/ios-client/test-mock.sh SIMULATOR_ID
cargo test -p oyna-transport
```

Tests cover fragmented TCP, HEVC fallback, touch/drag/keyboard wire messages,
secure pairing acceptance/rejection, audio playback callbacks, clipboard,
display changes, trackpad/scroll/zoom, saved credentials, discovery, background
resume, corrupt-frame recovery, dropped connections, stalled video with live
control traffic, and OYN2 playback. Logs and test results are under `.build/`.

For a manual enhanced mock (1280×720 encodetest clips only):

```sh
macos-host/.build/release/oyna-host --encodetest --codec h264 \
  --seconds 3 --fps 30 --out /tmp/oyna-test.h264
macos-host/.build/release/oyna-host --mock-stream /tmp/oyna-test.h264 \
  --codec h264 --fps 30 --port 15903 --name 'Oyna Mock' \
  --device-dir /tmp/oyna-device --pair-device
```

The enhanced mock emits a quiet stereo tone, two mock displays, and deterministic
clipboard text; it does not capture the desktop or inject input. The Python
mock also supports `--fragment-size`, `--disconnect-once-after`,
`--stall-once-after`, and `--corrupt-once-at` (frame counts).

## Unlocked iPhone or iPad

Pair the device, enable Developer Mode, and allow Local Network access. A development
account/team must be available in Xcode; override `DEVELOPMENT_TEAM` if needed. The
first build for a new device registers its UDID with the team automatically when
Xcode is signed in to that account.

```sh
# Device host with an offer open: pair by comparing the code and emblem.
PAIR_DEVICE=1 bash docs/ios-client/run-device.sh DEVICE_ID 192.168.1.4 5901 h264

# OPA2 long-code host: import the code, upgrade once, then delete it.
PAIRING_FILE='/absolute/private/pairing.key' \
  bash docs/ios-client/run-device.sh DEVICE_ID 192.168.1.4 5901 h264

# Explicit compatibility connection to the existing Windows host:
bash docs/ios-client/run-device.sh DEVICE_ID 192.168.1.5 5901 hevc
```

The helper uses Compatibility mode when neither `PAIR_DEVICE` nor `PAIRING_FILE`
is set. The connection form itself defaults to paired mode. A long code only
upgrades on hosts that speak `OPA2` (Windows and Android); the macOS host's
`--pairing-key-file` mode speaks `OPA1`, so use `--device-dir` there. Connections
default to **automatic quality**: the shared policy chooses resolution, frame
rate, codec, and bitrate from the device and network, and the form exposes
`Saver / Balanced / Quality / Latency` instead of raw knobs. Manual controls
live under Advanced when Automatic quality is off.

Launch flags for diagnostics/testing are `--host`, `--port`,
`--codec h264|hevc|av1`, `--autoconnect`, `--legacy`, `--udp`, `--no-reconnect`,
`--pairing-document NAME`, `--pairing-file PATH`, `--pair-device`, `--diagnostics`, `--intent saver|balanced|quality|latency`,
`--policy-shadow`, `--policy-active`, and `--legacy-quality`. Any explicit
`--width`, `--height`, `--fps`, `--bitrate`, or `--quality` argument also keeps
manual settings, so existing test harnesses are unchanged. `--diagnostics`
writes non-secret metrics to
`Documents/stream-metrics.json` once per second and the last connection error to
`Documents/stream-error.txt`. `--policy-shadow` logs the shared policy's
decisions without applying them; `--policy-active` applies the policy-chosen
initial mode and keeps shadow decisions visible. The helper accepts
`OYNA_POLICY=shadow|active` for the same flags. Desktop Swift integration
tests use `OYNA_PAIRED_TEST=1` and `OYNA_PAIRING_FILE`.

## Measurement and current limits

FPS counts decoded frames; decode time measures access-unit preparation and VideoToolbox decoding;
RTT is a control-channel round trip. These are not glass-to-glass latency.
Dropped frames count observed decoder/recovery events, rather than every
unrecovered network packet. Audio counters distinguish completed playback
callbacks from queue resets. The UDP feedback adapter subtracts the nominal
frame interval from arrival gaps to avoid treating sparse 30 fps video as congestion.

Audio is uncompressed signed 16-bit PCM over the reliable connection, intended
for LAN use, scheduled on the shared host-PTS playout timeline. There is no
microphone return path, compressed audio codec, Internet rendezvous, file
clipboard, relative game input, or per-client token revocation. Those are
separate extensions. High frame rate and real network loss need hardware
measurements; a 120 fps setting is not a measured performance claim.
Run `scripts/smoke-ios-real-device.sh` for a real-device handshake/decode check,
and use `docs/verification/latency-and-fuzz.md` for the external-camera
glass-to-glass and A/V skew procedure. See [VERIFICATION.md](VERIFICATION.md)
for evidence and remaining manual checks.
