# Oyna macOS host

A small, dependency-free Swift executable that turns a Mac into a low-latency
Oyna streaming host. It captures the main display with
**ScreenCaptureKit**, encodes it with **VideoToolbox** (hardware H.264 or
HEVC), and serves the stream plus remote input over a single TCP connection.
It advertises itself over Bonjour, so the Windows app can find it with one
click instead of a typed IP address.

This replaces Apple's built-in RFB server for video workloads: RFB can only
send raw/tiled pixels (about 240 Mbps for 1080p60). VideoToolbox turns the same
motion into a normal video stream, and the default constant-quality mode spends
bits only where the scene changes instead of padding every frame to a fixed
average. A complex scene can still use the configured ceiling. HEVC uses
roughly 40% fewer bits than H.264 at the same quality. The viewer
also exposes 90/120/144 fps; with **Match Mac refresh** enabled, the host
switches the panel to the selected rate before capture so those are real
frames, not duplicated 60 Hz frames.

## Requirements

- macOS 13 Ventura or newer (Apple silicon or Intel)
- Xcode 27 / Swift 6.4+ (the shared Apple protocol package uses Swift 6)
- Screen Recording permission (capture)
- Accessibility permission (remote mouse/keyboard)

Constant-quality mode (`--rc quality`, the default) additionally needs macOS 27
or newer. On older macOS the host automatically uses VBR and treats the
negotiated bitrate as an average target; no client change is required.

## Native iOS client and paired hosting

The [iPhone/iPad client](../docs/ios-client/README.md) can use a pinned TLS connection
with a secret client token. On macOS 15+, start the host with:

```sh
.build/release/oyna-host --port 5901 --name 'My Mac' --show-cursor \
  --pairing-key-file "$HOME/Library/Application Support/Oyna/pairing.key"
```

The host creates the private pairing code file and adjacent `.identity` directory.
Paste that code into the iOS app using a trusted transfer. Keep these files private;
the app stores credentials in Keychain. Paired sessions keep all traffic in TLS and
do not use the current unauthenticated OYN2 datagrams. Existing desktop clients
need the default legacy listener on a separate host invocation/port.

### Trusted-device pairing (shared core)

The current path is a six-digit comparison backed by `oyna-core`; no
long code is copied. Start the host with a device directory and open an offer:

```sh
.build/release/oyna-host --device-dir "$HOME/Library/Application Support/Oyna/device" \
  --pair-device --port 5901
```

The viewer (desktop app, Android app, or the macOS viewer with `--pair`) shows
the same six digits and four-slot emblem. The host prints the code and asks
`Allow? [y/N]`; `--accept-pairing` skips that prompt for rig tests. After the
comparison the host stores the viewer's identity and later sessions use mutual
TLS with no code. `--pair-device` opens an offer for two minutes; restart or add
a menu-bar action later to open another. `--device-dir` and `--pairing-key-file`
are alternatives, not combinable.

On a headless Mac over SSH the login Keychain is usually unavailable, so the
core falls back to a mode-0600 `wrapping.key` in the device directory. The
identity and trust store are still sealed; a GUI-session build uses the
Keychain when it can.

The capability extension supplies stereo 48 kHz system audio, explicit UTF-8
clipboard transfers (64 KB), selected-display capture/input, and live frame-rate
control. Audio is initially disabled until requested by the viewer. ScreenCaptureKit
captures audio excluding the host process. Input maps to the selected monitor's
global desktop origin. See [PROTOCOL.md](PROTOCOL.md) for negotiation and wire format.

`--mock-stream PATH` replays a 1280×720 encodetest clip with a quiet stereo tone,
two mock displays, and deterministic clipboard text. It skips capture/input
permissions and logs input instead of injecting it. `--codec` must match the clip.
This mode supports both paired TCP and legacy OYN2 for repeatable iOS tests.

## Menu-bar app

`App/` wraps the same library in a menu-bar app (`Oyna Host.app`) for daily use,
so nothing needs a Terminal:

```bash
cd macos-host/App
OYNA_CODESIGN_IDENTITY="Apple Development: you@example.com (TEAMID)" ./build.sh
cp -R ".build/Build/Products/Release/Oyna Host.app" /Applications/
```

The app is the only thing that needs the two grants if you use it daily; grant
them once in **System Settings → Privacy & Security → Device Control and Data
Access** (one switch covers Screen Recording and Accessibility in macOS 27) and
again under **Screen & System Audio Recording** if the row is listed separately.

What it does, all from the menu bar:

- **Start / Stop Sharing**, with the port editable before start.
- **Pause Sharing** keeps every viewer connected and pins the last frame, and
  sends them a notice saying why; Resume picks the stream back up.
- **Pair a Device…** opens a two-minute offer and shows how long it stays open.
  The comparison code appears in a window when the other device connects.
- **Trusted Devices…** lists the group with Revoke, the same store as
  `--list-devices` / `--revoke-device`.
- A floating banner appears for the first viewer and leaves with the last one,
  showing who it is, whether they can control, and Pause/Stop.
- **Start when I sign in** uses `SMAppService.mainApp`; onboarding turns it on
  after the first successful setup.
- Onboarding asks for both permissions with an explanation before macOS does,
  and polls them once a second so a grant is picked up without a relaunch.

Diagnostics live in `~/Library/Logs/Oyna Host/host.log` (rotated at 1 MB), which
is the log to read when the app was started by `launchd` and there is no
terminal. The identity and trusted-device store is
`~/Library/Application Support/dev.oyna.hostapp/device`, shared with the CLI, so
a device paired with one is trusted by the other; `device.lock` stops both from
serving the same identity at once.

## Build

```bash
cd macos-host
./build.sh
```

`build.sh` first builds the shared Rust OYN2 transport and the core library
(`cargo build -p oyna-transport --release` and
`cargo build -p oyna-core-ffi --release`), generates the UniFFI Swift
bindings (not committed), and then links both into the Swift host. A Rust
toolchain is required:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
```

The binary lands at `.build/release/oyna-host`. The host still works with
the TCP/OYN1 path when a viewer does not request UDP.

## The menu-bar app

`App/build.sh` builds `Oyna Host.app`, the daily-use wrapper around the same
kit: it starts and stops the host in-process, so the CLI flags below and the app
serve identical streams.

```bash
cd macos-host/App
OYNA_CODESIGN_IDENTITY="Apple Development: you@example.com (TEAMID)" ./build.sh
cp -R ".build/Build/Products/Release/Oyna Host.app" /Applications/
```

- **One code signature.** Screen Recording is granted to the signature, not the
  path, so rebuilds keep the grant only when the identity stays the same. An
  ad-hoc signature silently loses it and capture fails with `SCStreamErrorDomain
  -3801`.
- **Two permissions.** macOS 27 shows both in Privacy & Security → **Device
  Control and Data Access** (one switch per app). The onboarding window explains
  why before the system asks, and polls so a grant is picked up immediately.
- **Start at login** is `SMAppService.mainApp`, on after setup.
- **One host per identity.** `device.lock` (`flock`) stops the app and the CLI
  from serving the same identity at once; the second one exits with a message
  instead of corrupting the trusted-device store.
- **Logs** go to `~/Library/Logs/Oyna Host/host.log` (one previous generation
  kept), because a host started by `launchd` has no terminal.
- **Pause** keeps every viewer connected, stops sending frames and posts a
  `notice`, so the viewer keeps the last picture instead of freezing silently.

The app and the CLI share `~/Library/Application Support/dev.oyna.hostapp/device`,
so a device paired through one is trusted by the other.

## First run

```bash
# 1. Prove VideoToolbox works without needing Screen Recording permission.
.build/release/oyna-host --encodetest --seconds 2
.build/release/oyna-host --encodetest --codec hevc --seconds 2

# 2. Check that ScreenCaptureKit can see the display.
.build/release/oyna-host --list-displays

# 3. Prove capture + encode without a client. Writes an Annex-B file.
.build/release/oyna-host --selftest --seconds 5
open oyna-selftest.h264
```

`--encodetest` writes a length-prefixed Annex-B file (`oyna-encodetest.bin`)
and prints the encoded frame count. If it reports frames, the hardware encoder is
healthy and any remaining problem is capture permission or the network.

`--selftest` prints captured/encoded frame counts, effective fps and bitrate.
If the numbers look wrong, the host is the problem, not the network.

Then start the server:

```bash
# caffeinate keeps a headless Mac's display awake while you stream.
caffeinate -d -i -m .build/release/oyna-host --port 5901 --fps 144 --bitrate 80000
```

`--steady-cadence` is opt-in. It paces capture at the negotiated rate (up to
60 fps) on a dedicated timer/encode queue, copying the newest frame into a
CVPixelBuffer pool when a short gap needs a repeat. It is useful for testing a
source-limited desktop; the default source-aware path uses less host CPU.

`--bitrate` is a ceiling. The OynaStream viewer sends its own ceiling
(default 20 Mbps, selectable up to 80 Mbps in the overlay) and the host uses
the lower of the two, so a remote viewer cannot flood a constrained Wi-Fi link.
Live bitrate changes are clamped to the same host ceiling. The default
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
cd "$HOME/projects/rust/oyna/macos-host" || exit 1
caffeinate -d -i -m ./.build/release/oyna-host \
  --port 5901 --fps 144 --bitrate 80000 2>&1 | tee -a /tmp/oyna-host.log
```

`--quality` only changes the default for clients that do not send a quality
byte; the overlay's selection wins per session.

A sleeping display is the most common cause of `capture: no displays found`,
and on some panels waking it also resets a custom 1440p mode. `caffeinate -d`
prevents sleep while the host is running, but it cannot wake a panel that was
already asleep. The sample launcher therefore runs `caffeinate -u -t 2` before
starting the host.

The repository includes [`oyna-host.command`](oyna-host.command)
as a ready-to-copy launcher. Make it executable and open it from Terminal so
the permission prompts and the running host share the same TCC identity:

```bash
chmod +x oyna-host.command
open -a Terminal "$PWD/oyna-host.command"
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
oyna-host [options]

  --port N              TCP port (default 5901)
  --fps N               capture/encode ceiling (default 144)
  --bitrate N           hard bitrate ceiling in kbps (default 20000)
  --codec NAME          auto (default), h264, or hevc
  --rc NAME             quality (default; macOS 27) or vbr
  --quality N           constant-quality target 0.5...0.95 (default 0.72)
  --max-width N         clamp streamed width (default: native display)
  --max-height N        clamp streamed height (default: native display)
  --match-refresh       let clients switch the display refresh rate (default)
  --no-match-refresh    never change the display refresh rate
  --steady-cadence      opt-in <=60 fps pacer with duplicate pixel-buffer copies
  --show-cursor         draw the pointer into the captured frames
  --hide-cursor         do not capture the pointer (default)
  --list-displays       list displays and exit
  --selftest            record --seconds to an Annex-B file, then exit
  --encodetest          encode a synthetic pattern (no capture permission) and exit
  --seconds N           selftest/encodetest duration (default 5)
  --out PATH            output path (default oyna-selftest.{h264,h265} /
                        oyna-encodetest.{h264,h265})
```

`--codec auto` lets each client choose: the Windows viewer asks for HEVC when
its WebView2 can decode it and falls back to H.264 automatically. Pinning the
host with `--codec h264` is a useful way to verify that fallback.

Run it in the background with:

```bash
nohup .build/release/oyna-host --bitrate 12000 > oyna-host.log 2>&1 &
tail -f oyna-host.log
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

### High refresh (90-144 fps)

The viewer offers 30, 60, 90, 120 and 144 fps. **Match Mac refresh** is enabled
by default and sends hello flag bit 0; the host then picks a mode with the same
pixel size and the closest refresh rate at or above the request, and applies it
with the persistent Core Graphics configuration API. If the panel tops out
lower, the host clamps the negotiated fps and `helloAck` reports the real rate,
so the viewer never claims 120 fps while capturing 60. The selected mode stays
in place after disconnect; pass `--no-match-refresh` to keep the desktop mode
fixed, or uncheck the option in the viewer for a single session.

High refresh is hardware-dependent. On the base M4, 1080p120 and 1440p90 are
the safer targets; 1440p120 is near the media-engine limit and 1440p144 is an
experiment. The viewer can now select OYN2 UDP with per-frame FEC, NACK
recovery, microburst pacing, and ABR; TCP remains the compatibility fallback.

A locked-desktop cursor probe (2026-10-21) capped near **110 fps** for a 120 fps
request across HEVC/H.264 and 1080p/1440p, and delivered **~80 fps** for a 90 fps
request on this 120 Hz panel (the panel has no native 90 Hz mode). Those are
capture/cadence observations, not a game benchmark; repeat on an unlocked
desktop. Details are in `STREAMING-ROADMAP.md`.

The test Mac is a 27" 2560×1440 panel; with that mode active the host captures
and encodes true 2560×1440. **These rows predate the hardware-CQ fallback:**
VideoToolbox's low-latency HEVC specification selected the software encoder,
which rejected CQ, so the CQ rows actually used the average-bitrate fallback.
They remain a useful software-path throughput baseline; the current AVE
hardware-CQ path needs the same probe.

| Mode | Host | Windows viewer | Bitrate |
| --- | --- | --- | --- |
| 1440p60 HEVC, CQ 0.72 (default) | 56–58 fps | 57–58 fps decoded | 0.7–5 Mbps |
| 1440p60 HEVC, CQ 0.84 (Sharp) | 55–58 fps | 56–58 fps decoded | 1–2 Mbps |
| 1440p30 HEVC, CQ 0.72 | 29–30 fps | 31 fps decoded | 0.4–3.4 Mbps |
| 1440p60 HEVC, VBR 20 Mbps | 56–61 fps | 58 fps decoded | 18–20 Mbps |
| 1440p30 HEVC, VBR 20 Mbps | 29–30 fps | 31 fps decoded | 18–19 Mbps |
| 1080p60 H.264, VBR | 57–59 fps | 54–58 fps decoded | 5–8 Mbps |

The probe is a 1440p60 desktop/text scene: a detailed photo, 13 px monospace
text, a moving gradient tile and a ticker. The bitrate is content-dependent —
ScreenCaptureKit is changed-frames-only, and CQ spends bits only on the regions
that move. A busy game or video still climbs toward the ceiling, which is why
the ceiling and quality preset are both exposed. High-refresh sessions use the
same encoder and transport; the host log and the overlay's decoded-fps readout
are the quickest way to see what the panel and media engine actually sustain.

The viewer picks the full codec string from the handshake, including the
level implied by the frame rate: `avc1.64002a` (High 4.2) for 1080p60,
`avc1.640033` (High 5.1) for 1440p60, `avc1.640034` (High 5.2) for 1440p120
and 4K60, and `avc1.64003c`/`avc1.64003d` (High 6.0/6.1) for 4K120 and above.
HEVC uses `hev1.1.6.L150/L153/L156.B0` for 1080p60/1440p60/1440p120 and
`L183` (6.1) for 4K120.

The log reports the negotiated size and a once-per-second line with fps,
Mbps, frame count and keyframe count.

## Several viewers, view-only and approval

Each viewer gets its own ScreenCaptureKit stream and encoder, so one Mac can
serve a phone and a laptop at the same time.

- `--max-viewers N` sets the limit (default 4, maximum 8).
- `--view-only` makes every viewer watch-only: mouse, keyboard and clipboard
  are ignored.
- `--require-consent` shows a dialog on this Mac for each viewer: *Allow
  control*, *Watch only* or *Refuse*. No answer within 25 seconds refuses.

Every viewer costs encoder time and bandwidth, and `--match-refresh` changes
the display mode for everyone, so keep the limit low on a base-model Mac.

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
  `kVTVideoEncoderSpecification_EnableLowLatencyRateControl` is probed first,
  with `MaxFrameDelayCount = 0`, `RealTime`, and no frame reordering or temporal
  layers. The host retries without it if an older runtime rejects it.
- On the macOS 27/M4 test host, that specification selects the **software** HEVC
  encoder (`com.apple.videotoolbox.videoencoder.hevc.vcp`) at every tested frame
  rate. The software encoder rejects `ConstantQualityFactor`, so the host
  detects the rejection and retries with the explicit AVE hardware encoder ID
  (`com.apple.videotoolbox.videoencoder.ave.hevc`) without low-latency rate
  control. That keeps hardware encode and CQ; the AVE session also rejects
  `MaxFrameDelayCount`, so this path relies on `RealTime` plus no reordering.
  The log shows the probe rejection and then `encoder ready: ... hardware`.
- `PrioritizeEncodingSpeedOverQuality` is **enabled**: the selected frame rate
  comes first, and constant-quality mode still decides how many bits each frame
  gets. The 56-58 fps figure above is from the earlier software path, so it does
  not validate the current hardware-CQ path.
- ScreenCaptureKit delivers NV12 directly; there is no BGRA→NV12 conversion
  on the hot path.
- On the TCP path, socket writes happen on the encoder's callback queue, so a
  slow client back-pressures VideoToolbox instead of letting an unbounded queue
  build up. The OYN2 path instead hands frames to a bounded Rust queue and a
  background pacer, so the encoder callback never blocks on the network. The
  sender drops the newest frame when the queue is full and recovers on the next
  keyframe. See [STREAMING-ROADMAP.md](STREAMING-ROADMAP.md).
- CI builds this package against a real macOS 14 SDK on every push and runs the
  synthetic encoder test, so syntax/API drift is caught before it reaches a Mac.

## Discovery

The host publishes `_oyna._tcp` with Bonjour (`NetService`) and these
TXT keys: `name`, `codec=h264,hevc`, `ver=1`, `path=oynastream`. The Windows
viewer's **Scan** browses that service and fills in the address and port.
**Auto-connect** is on by default, so opening the OynaStream panel connects
as soon as a Mac is known; the checkbox disables it, and the manual
**Scan → Connect** flow still works. A typed IP works if multicast DNS is
blocked. This service is separate from macOS Screen Sharing's `_rfb._tcp`;
This is the only streaming path; RFB support was removed.

## Protocol

See [PROTOCOL.md](PROTOCOL.md). The wire format is deliberately small: a
16-byte header, an H.264 (codec 1) or HEVC (codec 2) access unit per video
packet, and fixed-layout input/control packets. The hello's flags byte uses bit
0 to request a display-refresh match, and it has an optional trailing quality
byte (50-95); older 14-byte hellos are still accepted. All integers are
big-endian.

## Troubleshooting

| Symptom | Cause |
| --- | --- |
| `selftest: captured=0` | Screen Recording permission not granted to the terminal |
| `capture: no displays found` | The display was already asleep; the launcher wakes it with `caffeinate -u -t 2`, then keeps it awake with `-d` |
| 1440p reverts to 1080p after idle | Set the mode with the persistent Core Graphics configuration API and keep the display awake |
| Stream connects but mouse/keyboard do nothing | Accessibility permission missing |
| `bind(:5901) failed` | Another host instance is running, or the port is taken |
| `rejected client: N viewer(s) already connected` | The `--max-viewers` limit is reached; raise it (max 8) or disconnect a viewer. A viewer refused at the consent prompt also sees "busy" |
| Viewer says H.264 after choosing HEVC | The host is pinned with `--codec h264`, or this WebView2 has no HEVC decoder (it falls back automatically) |
| Low fps but low CPU | The display is idle; ScreenCaptureKit only emits changed frames |
| CQ bitrate is under 1 Mbps | Expected on a static desktop: changed frames only, and CQ spends nothing on unchanged pixels |
| Text looks soft at Balanced | Choose **Sharp** in the overlay (0.84) and reconnect; **Efficient** is 0.60 |
| macOS older than 27 ignores `--quality` | ConstantQualityFactor is unavailable; the host falls back to VBR and the bitrate becomes an average target |
| Viewer shows a lower fps than selected | The panel or encoder could not reach the request; try 1080p120 or 1440p90, and check the host log for the negotiated refresh |
| Mac stays at 120/144 Hz after streaming | The display-mode switch is persistent; use `--no-match-refresh` or set the mode manually |
| Choppy over Wi-Fi | Try a lower `--bitrate` or `--fps`, or a 5 GHz channel with less interference |
