# Oyna Native Client Spike

A macOS-native, hardware-decoded video client for OynaStream. It connects
directly to the Windows NVENC host over OYN1/TCP and presents HEVC through
`AVSampleBufferDisplayLayer`.

This is the first step of the v2 native presenter work. It deliberately does
not yet integrate with the Tauri controls/input; the current Oyna app
remains the stable fallback.

## Build and run

```bash
cd macos-client
bash build.sh
open -a "$(pwd)/.build/OynaNativeClient.app" --args 192.168.1.5 5901 2560 1440 120 80000
```

Arguments are `host port width height fps bitrate_kbps`. The default is the
Windows host at `192.168.1.5:5901` at 2560x1440/120.

The app is signed with the local Apple Development identity so macOS grants the
Local Network permission. If the certificate name differs, override it:

```bash
CODE_SIGN_IDENTITY="Apple Development: ..." bash build.sh
```

## What it proves

- The host handshake and OYN1 video framing can be consumed outside Tauri.
- HEVC Annex-B parameter sets are converted to a `CMVideoFormatDescription`.
- Access units are converted to 4-byte length-prefixed NALs and decoded by
  `AVSampleBufferDisplayLayer` at the host's 120 fps.
- 1440p120 HEVC/TCP decoded at about 8-9% CPU on the M4 Mac mini during the test.
- Mouse and keyboard events are forwarded from the native window over the same
  OYN1 TCP connection.

## Not done yet

- UDP/OYN2 (current path is TCP).
- Tauri embedding and control/stats UI.
- Windows D3D11/DXVA and mobile presenters.

The render layer logs received/decode cadence to `/tmp/oyna-native.log`.

OYN1 framing/input packets and Annex-B splitting are shared with the new
[iOS SwiftUI client](../docs/ios-client/README.md) through `apple-client-core`.
Building now requires Swift 6.4 (Xcode 27); the macOS app retains its existing
deployment target and Swift language mode. Core framing, NAL boundary, input,
and coordinate tests run with `swift test --package-path ../apple-client-core`.
