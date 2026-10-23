# OrchardStream: remote relative input and latency measurements

Date: 2026-10-22

This note records the two remaining OrchardStream desktop verifications and the
mobile-presenter assessment. It supplements
`OrchardStream-Native-macOS-Integration-2026-10-22.md`.

## Remote relative mouse injection: verified

The action-4 path was exercised from a genuinely remote client, not loopback:

- Client: Mac mini at `192.168.1.3`, using
  `scripts/remote-relative-probe.py` (no dependencies; OPV1 over TCP with
  UDP media advertised so input is not back-pressured by unread video).
- Host: Windows `192.168.1.5:5901`, started with `--log-input`.
- Cursor probe: `scripts/cursor-position.ps1`.

Procedure:

```powershell
# Windows host: start the host with diagnostics, then park the cursor.
.\scripts\cursor-position.ps1 -X 400 -Y 400

# Mac (remote): send two relative bursts.
python3 scripts/remote-relative-probe.py 192.168.1.5 5901

# Windows host: read the cursor again.
.\scripts\cursor-position.ps1
```

Result:

```text
before: 400,400
host:   input: mouse peer=192.168.1.3 x=40    y=25    action=4
host:   input: mouse peer=192.168.1.3 x=65521 y=65526 action=4  # -15,-10
after:  425,415
net:    +25,+15
```

The host logged the remote peer, parsed both action-4 packets, and injected the
signed deltas. Movement was 1:1 for these deltas (pointer acceleration did not
change the net result). The local-client guard is intentionally unchanged:
loopback clients skip relative injection, and the native overlay ignores tagged
injected input to avoid feedback loops.

Packet layout used by the probe (12 bytes, big-endian):

```text
u16 x, u16 y, u8 buttons, u8 action, u16 reserved, i16 scroll_x, i16 scroll_y
```

For action 4, `x`/`y` are signed int16 deltas carried in the two u16 fields.

## Capture-to-present latency: measured

The native Windows presenter now instruments present latency:

- Rust records the receipt instant for each pushed PTS.
- The C++ presenter calls a present callback with the output sample's PTS after
  `Present` returns.
- `native_video_stats.presentLatencyMs` is the latest receive-to-present time.
- The native stats row shows `cap→present = streamMetrics.captureAgeMs +
  nativeStats.presentLatencyMs`.

Measurement setup:

- Windows host and Windows native viewer on the same machine (loopback UDP).
- 2560x1440 @ 120 fps, HEVC, 80 Mbps, native D3D11/Media Foundation path.
- 16 samples at 400 ms intervals while decoding at 120 fps.

Result (milliseconds):

| Metric | min | median | max |
| --- | ---: | ---: | ---: |
| capture → present | 12.26 | **14.44** | 15.51 |

Median components: capture age 5.7 ms, encode 5.4 ms, transport 0.3 ms, RTT
0.3 ms, receive → present 8.6 ms. Receive → present includes native decode and
the vsync wait at 120 Hz.

This is **capture-to-present**, not true glass-to-glass. It excludes:

- the phase between the source pixel changing and the capture API acquiring it
  (up to one frame interval, 8.3 ms at 120 Hz),
- display scanout after present,
- camera/external-sensor measurement error.

A rough glass-to-glass estimate is therefore ~20–30 ms on this loopback setup.
Use `scripts/latency-flash.ps1` plus a 120/240 fps phone filming the host and
viewer screens for a true external measurement:

```powershell
# On the captured host desktop (ideally the viewer is on another screen/device)
.\scripts\latency-flash.ps1 -IntervalMs 500
```

The script flips a full-screen white/black field and prints UTC flip timestamps.
Film both screens; the frame offset between the host flip and the viewer flip is
the glass-to-glass latency.

## Mobile presenters

An Android presenter is now implemented in `android-client/`:

- Kotlin 2.4.21, coroutines/Flow, AndroidX, Kotlin DSL, and a version catalog;
  no Compose for this single full-screen video/IME surface.
- OPV1/TCP handshake, H.264/HEVC Annex-B access units, `MediaCodec` into a
  `TextureView`, touch → absolute mouse, relative action-4 game mode,
  two-finger wheel scrolling, hardware keyboard → X11 keysyms, and an
  IME-backed soft keyboard. HEVC uses VPS+SPS+PPS for CSD; H.264 uses the
  device's decoder when HEVC is unavailable.
- Soft keyboard taps (`a`, `v`, `x`, backspace) produced the expected keysyms
  (`0x0061`, `0x0076`, `0x0078`, `0xFF08`) in the mock host.
- REL mode produced action-4 deltas with `buttons=1`, a release, and a tap
  down/up; switching back to ABS produced action 1/2.
- Verified against a synthetic OPV1 replay of the macOS `encodetest` pattern:
  1280x720@30 H.264 renders as color bars, and touch/key input arrives as
  `MOUSE x=640 y=360 action=1/2` and `KEY 0x0061`.
- Verified against the real Windows NVENC host at 1440x1080@61 H.264: the live
  Windows game screen rendered in the TextureView (450+ decoded frames), and a
  center tap moved the host cursor to the mapped center. The client requests
  61 fps so the Windows host takes its DXGI path; the 30 fps WGC path stalled
  in this environment.
- The first keyframe is handed to the decoder on the reader thread as soon as
  the ACK arrives, so SPS/PPS are not lost while the UI thread starts up.
- The emulator's direct LAN route to the Windows host was unavailable, so the
  real-host test used a Mac-side TCP proxy at `10.0.2.2:5901`. A phone on the
  LAN should connect to the host IP directly.

Current Android limits: TCP only, H.264 only, no audio/clipboard.

iOS is still not implemented. The Mac has Xcode 27.1, Swift 6.4, and an iPhone
15 Pro Max listed by `devicectl` (currently unavailable/not connected). The
durable path remains a shared OPV1/OPV2 client core with SwiftUI +
VideoToolbox on iOS and Compose + MediaCodec on Android. The existing macOS
Swift spike (`macos-client/Sources/OrchardNativeClient/main.swift`) has the
handshake and Annex-B → VideoToolbox pieces to reuse.

Until iOS is built and tested on a device, iOS presenters remain
unimplemented. Android is implemented and emulator-verified.
