# OrchardPane macOS host

A small, dependency-free Swift executable that turns a Mac into a low-latency
OrchardPane streaming host. It captures the main display with
**ScreenCaptureKit**, encodes it with **VideoToolbox** (hardware H.264), and
serves the stream plus remote input over a single TCP connection.

This replaces Apple's built-in RFB server for video workloads: RFB can only
send raw/tiled pixels (about 240 Mbps for 1080p60), while H.264 delivers the
same motion at 10-25 Mbps with a fraction of the host CPU and no 50 ms
per-frame zlib cost.

## Requirements

- macOS 13 Ventura or newer (Apple silicon or Intel)
- Xcode Command Line Tools (`xcode-select --install`) with Swift 5.7+
- Screen Recording permission (capture)
- Accessibility permission (remote mouse/keyboard)

## Build

```bash
cd macos-host
swift build -c release
```

The binary lands at `.build/release/orchardpane-host`.

## First run

```bash
# 1. Prove VideoToolbox works without needing Screen Recording permission.
.build/release/orchardpane-host --encodetest --seconds 2

# 2. Check that ScreenCaptureKit can see the display.
.build/release/orchardpane-host --list-displays

# 3. Prove capture + encode without a client. Writes an Annex-B file.
.build/release/orchardpane-host --selftest --seconds 5
open orchardpane-selftest.h264
```

`--encodetest` writes a length-prefixed Annex-B file (`orchardpane-encodetest.bin`)
and prints the encoded frame count. If it reports frames, the hardware encoder is
healthy and any remaining problem is capture permission or the network.

`--selftest` prints captured/encoded frame counts, effective fps and bitrate.
If the numbers look wrong, the host is the problem, not the network.

Then start the server:

```bash
.build/release/orchardpane-host --port 5901 --fps 60 --bitrate 12000
```

`--bitrate` is a ceiling. The OrchardStream viewer negotiates its own rate
(default 12 Mbps, selectable in the overlay) and the host clamps it to this
value, so a remote viewer can never flood a constrained Wi-Fi link.

## Permissions

macOS treats a bare binary launched from a terminal as part of that terminal,
so the permission prompts are usually attributed to **Terminal** (or iTerm):

1. Run `--selftest` once and accept the *Screen Recording* prompt.
2. Open **System Settings → Privacy & Security → Screen Recording** and enable
   your terminal if it is not already on.
3. Open **System Settings → Privacy & Security → Accessibility** and enable
   your terminal as well (remote input is dropped silently without it).
4. Quit and reopen the terminal so the permission takes effect for new
   processes.

If you copy the binary somewhere and run it directly, add that binary to both
lists instead.

The macOS firewall asks whether to allow incoming connections the first time
the server listens. Allow it on the local network.

## Usage

```
orchardpane-host [options]

  --port N            TCP port (default 5901)
  --fps N             capture/encode ceiling (default 60)
  --bitrate N         maximum H.264 bitrate in kbps (default 20000)
  --max-width N       clamp streamed width (default 1920)
  --max-height N      clamp streamed height (default 1080)
  --show-cursor       draw the pointer into the captured frames
  --hide-cursor       do not capture the pointer (default)
  --list-displays     list displays and exit
  --selftest          record --seconds to an .h264 file, then exit
  --encodetest        encode a synthetic pattern (no capture permission) and exit
  --seconds N         selftest/encodetest duration (default 5)
  --out PATH          output path (default orchardpane-selftest.h264 / orchardpane-encodetest.bin)
```

Run it in the background with:

```bash
nohup .build/release/orchardpane-host --bitrate 12000 > orchardpane-host.log 2>&1 &
tail -f orchardpane-host.log
```

The macOS pointer is hidden by default; the viewer draws its own cursor so it
never lags behind the physical mouse. Pass `--show-cursor` if you need the exact
macOS pointer shape, at the cost of a slightly trailing second cursor.

### Resolution

The capture is scaled (never cropped) to the requested size, so a 4K or Retina
display is downsampled to 1920x1080 by default. To stream the full panel:

```bash
.build/release/orchardpane-host --max-width 3840 --max-height 2160 --bitrate 40000
```

The Windows viewer picks the matching H.264 level (4.2 for 1080p, 5.0 for 1440p,
5.1 for 4K) from the handshake.

The log reports the negotiated size and a once-per-second line with fps,
Mbps, frame count and keyframe count.

## Encoder notes

- H.264 High profile, 4:2:0, hardware-accelerated (VideoToolbox).
- No frame reordering, 2-second keyframe interval, in-band SPS/PPS on every
  keyframe so decoders can join at any time.
- Annex-B output, so browsers can feed it straight into WebCodecs without an
  `avcC` description (`avc1.64002a`).
- ScreenCaptureKit delivers NV12 directly; there is no BGRA→NV12 conversion
  on the hot path.
- Socket writes happen on the encoder's callback queue, so a slow client
  back-pressures VideoToolbox instead of letting an unbounded queue build up.
- VBR bursts are capped at 1.5x the negotiated bitrate over a one-second window
  (`kVTCompressionPropertyKey_DataRateLimits`), so high-motion scenes cannot
  flood a Wi-Fi link.
- CI builds this package against a real macOS 14 SDK on every push and runs the
  synthetic encoder test, so syntax/API drift is caught before it reaches a Mac.

## Protocol

See [PROTOCOL.md](PROTOCOL.md). The wire format is deliberately small: a
16-byte header, an H.264 access unit per video packet, and fixed-layout
input/control packets. All integers are big-endian.

## Troubleshooting

| Symptom | Cause |
| --- | --- |
| `selftest: captured=0` | Screen Recording permission not granted to the terminal |
| Stream connects but mouse/keyboard do nothing | Accessibility permission missing |
| `bind(:5901) failed` | Another host instance is running, or the port is taken |
| `rejected client: a stream is already active` | Only one client per host process |
| Low fps but low CPU | The display is idle; ScreenCaptureKit only emits changed frames |
| Choppy over Wi-Fi | Try a lower `--bitrate` or `--fps`, or a 5 GHz channel with less interference |
