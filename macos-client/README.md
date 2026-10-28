# OrchardPane Native Client Spike

A macOS-native, hardware-decoded video client for OrchardStream. It connects
directly to the Windows NVENC host over OPV1/TCP and presents HEVC through
`AVSampleBufferDisplayLayer`.

This is the first step of the v2 native presenter work. It deliberately does
not yet integrate with the Tauri controls/input; the current OrchardPane app
remains the stable fallback.

## Build and run

```bash
cd macos-client
bash build.sh
open -a "$(pwd)/.build/OrchardNativeClient.app" --args 192.168.1.5 5901 2560 1440 120 80000
```

Arguments are `host port width height fps bitrate_kbps`. The default is the
Windows host at `192.168.1.5:5901` at 2560x1440/120.

The app is signed with the local Apple Development identity so macOS grants the
Local Network permission. If the certificate name differs, override it:

```bash
CODE_SIGN_IDENTITY="Apple Development: ..." bash build.sh
```

## Decode recovery and fault injection

A VideoToolbox decode error asks the host for a keyframe through the shared
control packet (command 1), at most once per 500 ms. While waiting, non-key
access units are dropped instead of feeding a corrupt reference to the decoder
or the display layer. The client logs one summary per burst
(`decode failed (-12909) x N, requested keyframe … recovered after M ms`) and a
once-per-second `decode_errors=… keyframe_requests=… decode_recoveries=…
decode_dropped=…` line.

For a deterministic failure test, set `ORCHARD_FAULT_DROP_FRAMES=N` in the
client environment. It drops `N` consecutive non-key access units before the
decoder once per 10 s, which produces the same reference-loss errors as a
network stall. It is a diagnostic option, off by default, and has no effect on
a normal run.

## What it proves

- The host handshake and OPV1 video framing can be consumed outside Tauri.
- HEVC Annex-B parameter sets are converted to a `CMVideoFormatDescription`.
- Access units are converted to 4-byte length-prefixed NALs and decoded by
  `AVSampleBufferDisplayLayer` at the host's 120 fps.
- 1440p120 HEVC/TCP decoded at about 8-9% CPU on the M4 Mac mini during the test.
- Mouse and keyboard events are forwarded from the native window over the same
  OPV1 TCP connection.

## Not done yet

- UDP/OPV2 (current path is TCP).
- Tauri embedding and control/stats UI.
- Windows D3D11/DXVA and mobile presenters.

The render layer logs received/decode cadence to `/tmp/orchard-native.log`.

OPV1 framing/input packets and Annex-B splitting are shared with the new
[iOS SwiftUI client](../docs/ios-client/README.md) through `apple-client-core`.
Building now requires Swift 6.4 (Xcode 27); the macOS app retains its existing
deployment target and Swift language mode. Core framing, NAL boundary, input,
and coordinate tests run with `swift test --package-path ../apple-client-core`.
