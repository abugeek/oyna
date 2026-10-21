# OrchardPane macOS host

A small, dependency-free Swift executable that turns a Mac into a low-latency
OrchardPane streaming host. It captures the main display with
**ScreenCaptureKit**, encodes it with **VideoToolbox** (hardware H.264 or
HEVC), and serves the stream plus remote input over a single TCP connection.
It advertises itself over Bonjour, so the Windows app can find it with one
click instead of a typed IP address.

This replaces Apple's built-in RFB server for video workloads: RFB can only
send raw/tiled pixels (about 240 Mbps for 1080p60). VideoToolbox turns the same
motion into a normal video stream, and the default constant-quality mode spends
bits only where the scene changes: on a 1440p60 desktop/text probe it averaged
**0.7-5 Mbps** while a complex scene can still use the configured ceiling.
HEVC uses roughly 40% fewer bits than H.264 at the same quality.

## Requirements

- macOS 13 Ventura or newer (Apple silicon or Intel)
- Xcode Command Line Tools (`xcode-select --install`) with Swift 5.7+
- Screen Recording permission (capture)
- Accessibility permission (remote mouse/keyboard)

Constant-quality mode (`--rc quality`, the default) additionally needs macOS 27
or newer. On older macOS the host automatically uses VBR and treats the
negotiated bitrate as an average target; no client change is required.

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

`--bitrate` is a ceiling. The OrchardStream viewer sends its own ceiling
(default 20 Mbps, selectable in the overlay) and the host uses the lower of the
two, so a remote viewer cannot flood a constrained Wi-Fi link. The default
rate-control mode is constant quality (`--rc quality`, `--quality 0.72`): the
encoder spends only what the scene needs, up to that ceiling. The CQ path adds a
1.15x burst headroom to the cap, so a complex frame can briefly exceed the
selected value by 15%; the average remains far below it. The Windows overlay
exposes **Efficient (0.60)**, **Balanced (0.72)** and **Sharp (0.84)** targets;
`--rc vbr` is available when a predictable average matters more than spending
bits only on detail.

The launcher used on the test Mac is:

```sh
#!/bin/sh
cd "$HOME/projects/rust/orchardpane/macos-host" || exit 1
caffeinate -d -i -m ./.build/release/orchardpane-host \
  --port 5901 --bitrate 40000 2>&1 | tee -a /tmp/orchardpane-host.log
```

`--quality` only changes the default for clients that do not send a quality
byte; the overlay's selection wins per session.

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
  --bitrate N         hard bitrate ceiling in kbps (default 20000)
  --codec NAME        auto (default), h264, or hevc
  --rc NAME           quality (default; macOS 27) or vbr
  --quality N         constant-quality target 0.5...0.95 (default 0.72)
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
| 1440p60 HEVC, CQ 0.72 (default) | 56–58 fps | 57–58 fps decoded | 0.7–5 Mbps |
| 1440p60 HEVC, CQ 0.84 (Sharp) | 55–58 fps | 56–58 fps decoded | 1–2 Mbps |
| 1440p30 HEVC, CQ 0.72 | 29–30 fps | 31 fps decoded | 0.4–3.4 Mbps |
| 1440p60 HEVC, VBR 20 Mbps | 56–61 fps | 58 fps decoded | 18–20 Mbps |
| 1440p30 HEVC, VBR 20 Mbps | 29–30 fps | 31 fps decoded | 18–19 Mbps |
| 1080p60 H.264, VBR | 57–59 fps | 54–58 fps decoded | 5–8 Mbps |

The CQ rows were measured with the low-latency encoder specification on a
1440p60 desktop/text probe: a detailed photo, 13 px monospace text, a moving
gradient tile and a ticker. The bitrate is content-dependent — ScreenCaptureKit
is changed-frames-only, and CQ spends bits only on the regions that move. A
busy game or video still climbs toward the ceiling, which is why the ceiling
and quality preset are both exposed. The VBR rows are the earlier fixed-rate
baseline and remain useful for comparison.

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
- Constant quality by default: macOS 27's
  `kVTCompressionPropertyKey_ConstantQualityFactor` with the negotiated bitrate
  as a 1.15x hard `DataRateLimits` cap. `--rc vbr` uses
  `kVTCompressionPropertyKey_VariableBitRate` plus `VBVMaxBitRate` at 1.5x the
  target on macOS 26+, and `AverageBitRate` plus `DataRateLimits` on older
  systems.
- Low-latency encoder specification:
  `kVTVideoEncoderSpecification_EnableLowLatencyRateControl`,
  `MaxFrameDelayCount = 0`, `RealTime`, and no frame reordering or temporal
  layers. The host retries without the spec if an older runtime rejects it.
- `PrioritizeEncodingSpeedOverQuality` is **enabled**: 60 fps comes first, and
  constant-quality mode still decides how many bits each frame gets. On the
  1440p60 probe the encoder held 56-58 fps with no visible quality penalty.
- ScreenCaptureKit delivers NV12 directly; there is no BGRA→NV12 conversion
  on the hot path.
- Socket writes happen on the encoder's callback queue, so a slow client
  back-pressures VideoToolbox instead of letting an unbounded queue build up.
  This is deliberately simple: under real congestion it can raise latency
  because TCP is reliable and ordered. The UDP/FEC/NACK transport is the next
  milestone; see [STREAMING-ROADMAP.md](STREAMING-ROADMAP.md).
- CI builds this package against a real macOS 14 SDK on every push and runs the
  synthetic encoder test, so syntax/API drift is caught before it reaches a Mac.

## Discovery

The host publishes `_orchardpane._tcp` with Bonjour (`NetService`) and these
TXT keys: `name`, `codec=h264,hevc`, `ver=1`, `path=orchardstream`. The Windows
viewer's **Scan** browses that service and fills in the address and port.
**Auto-connect** is on by default, so opening the OrchardStream panel connects
as soon as a Mac is known; the checkbox disables it, and the manual
**Scan → Connect** flow still works. A typed IP works if multicast DNS is
blocked. This service is separate from macOS Screen Sharing's `_rfb._tcp`;
the RFB path keeps using port 5900 and the existing session code.

## Protocol

See [PROTOCOL.md](PROTOCOL.md). The wire format is deliberately small: a
16-byte header, an H.264 (codec 1) or HEVC (codec 2) access unit per video
packet, and fixed-layout input/control packets. The hello has an optional
trailing quality byte (50-95); older 14-byte hellos are still accepted. All
integers are big-endian.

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
| CQ bitrate is under 1 Mbps | Expected on a static desktop: changed frames only, and CQ spends nothing on unchanged pixels |
| Text looks soft at Balanced | Choose **Sharp** in the overlay (0.84) and reconnect; **Efficient** is 0.60 |
| macOS older than 27 ignores `--quality` | ConstantQualityFactor is unavailable; the host falls back to VBR and the bitrate becomes an average target |
| Choppy over Wi-Fi | Try a lower `--bitrate` or `--fps`, or a 5 GHz channel with less interference |
