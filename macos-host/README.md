# OrchardPane macOS host

A small, dependency-free Swift executable that turns a Mac into a low-latency
OrchardPane streaming host. It captures the main display with
**ScreenCaptureKit**, encodes it with **VideoToolbox** (hardware H.264 or
HEVC), and serves the stream plus remote input over a single TCP connection.
It advertises itself over Bonjour, so the Windows app can find it with one
click instead of a typed IP address.

This replaces Apple's built-in RFB server for video workloads: RFB can only
send raw/tiled pixels (about 240 Mbps for 1080p60), while H.264 delivers the
same motion at 10-25 Mbps and HEVC at roughly 40% less than that, with a
fraction of the host CPU and no 50 ms per-frame zlib cost.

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
.build/release/orchardpane-host --encodetest --codec hevc --seconds 2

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
# caffeinate keeps a headless Mac's display awake while you stream.
caffeinate -d -i -m .build/release/orchardpane-host --port 5901 --fps 60 --bitrate 40000
```

`--bitrate` is a ceiling. The OrchardStream viewer negotiates its own rate
(default 20 Mbps, selectable in the overlay) and the host clamps it to this
value, so a remote viewer can never flood a constrained Wi-Fi link. The
launcher used on the test Mac is:

```sh
#!/bin/sh
cd "$HOME/projects/rust/orchardpane/macos-host" || exit 1
caffeinate -d -i -m ./.build/release/orchardpane-host \
  --port 5901 --bitrate 40000 2>&1 | tee -a /tmp/orchardpane-host.log
```

A sleeping display is the most common cause of `capture: no displays found`,
and on some panels waking it also resets a custom 1440p mode. `caffeinate -d`
prevents both while the host is running.

The repository includes [`orchardpane-host.command`](orchardpane-host.command)
as a ready-to-copy launcher. Make it executable and open it from Terminal so
the permission prompts and the running host share the same TCC identity:

```bash
chmod +x orchardpane-host.command
open -a Terminal "$PWD/orchardpane-host.command"
```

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
  --bitrate N         bitrate ceiling in kbps (default 20000)
  --codec NAME        auto (default), h264, or hevc
  --rc NAME           vbr (default) or quality (macOS 27 constant quality)
  --max-width N       clamp streamed width (default: native display)
  --max-height N      clamp streamed height (default: native display)
  --show-cursor       draw the pointer into the captured frames
  --hide-cursor       do not capture the pointer (default)
  --list-displays     list displays and exit
  --selftest          record --seconds to an Annex-B file, then exit
  --encodetest        encode a synthetic pattern (no capture permission) and exit
  --seconds N         selftest/encodetest duration (default 5)
  --out PATH          output path (default orchardpane-selftest.{h264,h265} /
                      orchardpane-encodetest.{h264,h265})
```

`--codec auto` lets each client choose: the Windows viewer asks for HEVC when
its WebView2 can decode it and falls back to H.264 automatically. Pinning the
host with `--codec h264` is a useful way to verify that fallback.

Run it in the background with:

```bash
nohup .build/release/orchardpane-host --bitrate 12000 > orchardpane-host.log 2>&1 &
tail -f orchardpane-host.log
```

The macOS pointer is hidden by default; the viewer draws its own cursor so it
never lags behind the physical mouse. Pass `--show-cursor` if you need the exact
macOS pointer shape, at the cost of a slightly trailing second cursor.

### Resolution and display mode

The viewer offers 1080p, 1440p and 4K. The host clamps that request to the
display's current pixel size and **never upscales**, so a 1080p desktop cannot
become a real 1440p stream just by asking for it. Set the Mac's display to the
resolution you want first:

- **System Settings → Displays** for interactive use.
- Or, on a headless Mac, set the mode persistently with the Core Graphics
  display-configuration API (`CGBeginDisplayConfiguration` +
  `CGConfigureDisplayWithDisplayMode` + `CGCompleteDisplayConfiguration(...,
  .permanently)`). The older `CGDisplaySetDisplayMode` call can appear to work
  and then silently revert on this macOS.

The test Mac is a 27" 2560×1440 panel; with that mode active the host captures
and encodes true 2560×1440:

| Mode | Host | Windows viewer | Bitrate |
| --- | --- | --- | --- |
| 1440p60 HEVC | 56–61 fps | 58 fps decoded | 18–20 Mbps |
| 1440p30 HEVC | 29–30 fps | 31 fps decoded | 18–19 Mbps |
| 1080p60 H.264 | 57–59 fps | 54–58 fps decoded | 5–8 Mbps |

The viewer picks the full codec string from the handshake: `avc1.64002a` (High
4.2) for 1080p, `avc1.640032`/`avc1.640033` for 1440p/4K, and
`hev1.1.6.L150/L153/L156.B0` for HEVC 1080p60/1440p60/4K.

The log reports the negotiated size and a once-per-second line with fps,
Mbps, frame count and keyframe count.

## Encoder notes

- **HEVC Main** by default (H.264 High as the negotiated fallback), 4:2:0,
  hardware-accelerated by the M-series media engine. On the synthetic
  1440p60 test HEVC produced 1.19 MB where H.264 needed 2.99 MB at the same
  quality target (~2.5x fewer bits).
- No frame reordering or temporal layers, so every access unit is immediately
  decodable and latency stays low.
- A 10-second keyframe interval. TCP already guarantees delivery, so frequent
  IDRs only created bitrate spikes and visible quality dips; the viewer can
  request an immediate keyframe after a reconnect.
- In-band parameter sets on every keyframe: SPS/PPS for H.264, VPS/SPS/PPS for
  HEVC. Browsers can feed Annex-B straight into WebCodecs without an
  `avcC`/`hvcC` description (`avc1.*` / `hev1.*`).
- Modern rate control: on macOS 26+ the host uses
  `kVTCompressionPropertyKey_VariableBitRate` plus `VBVMaxBitRate` at 1.5x the
  negotiated target; older systems fall back to `AverageBitRate` plus a hard
  `DataRateLimits` cap. `--rc quality` opts into macOS 27's
  `ConstantQualityFactor` (0.72) with the negotiated rate as a 1.15x hard cap.
- `PrioritizeEncodingSpeedOverQuality` is disabled: the M4 encoder still
  sustains 1440p60 with headroom and spends the spare cycles on compression.
- ScreenCaptureKit delivers NV12 directly; there is no BGRA→NV12 conversion
  on the hot path.
- Socket writes happen on the encoder's callback queue, so a slow client
  back-pressures VideoToolbox instead of letting an unbounded queue build up.
- CI builds this package against a real macOS 14 SDK on every push and runs the
  synthetic encoder test, so syntax/API drift is caught before it reaches a Mac.

## Discovery

The host publishes `_orchardpane._tcp` with Bonjour (`NetService`) and these
TXT keys: `name`, `codec=h264,hevc`, `ver=1`, `path=orchardstream`. The Windows
viewer's **Scan** button browses that service and fills in the address and
port, so after installing the app on both machines the usual flow is
**Scan → Connect**. A manually typed IP still works if multicast DNS is
blocked. This service is separate from macOS Screen Sharing's `_rfb._tcp`;
the RFB path keeps using port 5900 and the existing session code.

## Protocol

See [PROTOCOL.md](PROTOCOL.md). The wire format is deliberately small: a
16-byte header, an H.264 (codec 1) or HEVC (codec 2) access unit per video
packet, and fixed-layout input/control packets. All integers are big-endian.

## Troubleshooting

| Symptom | Cause |
| --- | --- |
| `selftest: captured=0` | Screen Recording permission not granted to the terminal |
| `capture: no displays found` | The display is asleep; launch the host under `caffeinate -d -i -m` and wake the panel |
| 1440p reverts to 1080p after idle | Set the mode with the persistent Core Graphics configuration API and keep the display awake |
| Stream connects but mouse/keyboard do nothing | Accessibility permission missing |
| `bind(:5901) failed` | Another host instance is running, or the port is taken |
| `rejected client: a stream is already active` | Only one client per host process |
| Viewer says H.264 after choosing HEVC | The host is pinned with `--codec h264`, or this WebView2 has no HEVC decoder (it falls back automatically) |
| Low fps but low CPU | The display is idle; ScreenCaptureKit only emits changed frames |
| Choppy over Wi-Fi | Try a lower `--bitrate` or `--fps`, or a 5 GHz channel with less interference |
