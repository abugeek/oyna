# Android video quality matrix - 25 October 2026

## Summary

Measured on a real Honor TFY-LX1 over a 2.4 GHz Wi-Fi link against the macOS
ScreenCaptureKit host. 1080p60 is viable on this phone with both H.264 and HEVC,
and H.264 CQ 84 is the best quality-per-bit setting observed. 1440p is not
decodable by this SoC at all. The panel is 90 Hz, but the vendor refresh setting
was **Auto**, which kept the active mode at 60. Selecting **High** and cycling
the screen made it 90 Hz; a 720p90 replay then arrived, decoded, and presented
90 fps with 0 stutters p50. The 120 fps replay decoded at 120 but the 90 Hz
panel cannot present 120.

Fresh Android installs now default to **1080p60, H.264, CQ 84, 8 Mbps**. The
previous 720p60 default remains a preset and is still the right choice on a
congested link.

## Test setup

| Component | Configuration |
|---|---|
| Host | Apple M4 Mac mini, macOS 27.0.1, 2560x1440 @ 120 Hz display |
| Capture | ScreenCaptureKit, H.264/HEVC VideoToolbox hardware, constant quality |
| Network | Wi-Fi 2.4 GHz channel 11 (2462 MHz), RSSI -54 dBm, 96 Mbps link |
| Phone | Honor TFY-LX1, 1080x2388 90 Hz panel; vendor refresh **Auto** was active 60 Hz, **High** + screen cycle activated 90 Hz |
| Client | Android debug build with the quality dialog and decoder fallback |
| Probe | `scripts/android-stream-probe.py`, 15-35 s runs, first 2 s excluded |
| Content | `scripts/latency-probe.html` (animated circles, sweeping bar, barcode) |
| Clock | Mac clock measured 1502 ms behind the PC; probe latency corrected by that offset |
| Firmware | Android 13-class vendor stack, H.264/HEVC OMX.qcom decoders |

The barcode latency is host-draw to phone-surface. It excludes host compositor
scanout and phone scanout, and the PixelCopy reader itself adds load. Treat it
as a relative pipeline measurement, not glass-to-glass.

## Matrix

`arr/dec/pres` are p50 frames per second. `kbps` is median/p95 video bitrate.
`dq` is p50/p95 frames in MediaCodec's input queue. `lat` is corrected barcode
p50. A dash means the probe did not record that field.

| Mode | Codec | CQ | Ceiling | arr/dec/pres | kbps | dq | lat | Notes |
|---|---|---|---|---|---|---|---|---|
| 720p60 | H.264 | 72 | 6 M | 60/60/60 | 2016/2108 | 0-2 | 110 ms | Clean, 0 stutters p50 |
| 720p60 | H.264 | 84 | 8 M | 53/53/52 | 2177/2309 | 1/1 | 140 ms | Host emitted ~53 fps, source-limited |
| 720p30 | H.264 | 72 | 4 M | 30/30/30 | 1137/1376 | 0/1 | - | Exact capture pacing; 1 stutter/s p50 |
| 1080p60 | H.264 | 60 | 6 M | 60/60/60 | 1450/1675 | 1/2 | 141 ms | 0 stutters |
| 1080p60 | H.264 | 72 | 6 M | 60/60/60 | 1481/1750 | 1/2 | 127 ms | 0 stutters p50 |
| 1080p60 | H.264 | 84 | 12 M | 60/60/60 | 2634/3123 | 1/2 | 141 ms | Best visual result; 0 stutters p50 |
| 1080p60 | HEVC | 72 | 6 M | 60/60/60 | 1648/1907 | 1/1 | 133 ms | Also viable; not the default |
| 1080p90 | H.264 | 72 | 6 M | 60/60/60 | 1408/1731 | 1/2 | - | Auto/60 and source-limited; 33 stutters/s, stayed UDP |
| 1440p60 | H.264 | 72 | 6 M | fallback | 1363/1665 | 1/2 | 162 ms | Decoder rejected 1440p, stream restarted at 1080p |
| 1440p30 | H.264 | 84 | 8 M | fallback | 1444/1795 | 1/1 | - | 1440p30 also rejected; restarted at 1080p30 |
| 1440p60 | HEVC | 72 | 6 M | 0/0/0 | 2171/2459 | 0/0 | - | Decoder rejected 1440p |
| 720p120 | H.264 replay | - | 6 M | 120/120/60 | 1352/1469 | 2.5/7 | - | 120 decoded; 90 Hz panel presented 60 while Auto/60 was active |
| 720p90 | H.264 replay | - | 6 M | 90/91/90 | 1038/1118 | 3/8 | - | Active 90 Hz; 0 stutters p50, 11.1 ms PTS cadence |
| 1080p60 + input | H.264 | 84 | 12 M | 63/63/60 | 2547/2883 | 1/2 | - | Concurrent tap/swipe/key load, 0 stutters |

Latency values are corrected for the Mac-vs-PC clock offset measured at the
start of the session. Raw barcode values were about 1.5 s higher.

## Findings

### 1080p60 is the right high-quality mode here

H.264 1080p60 held 60 arrived/decoded/presented fps with 1-2 queued decoder
frames. CQ 84 raised the median bitrate from about 1.5 Mbps (CQ 60/72) to
2.6 Mbps and produced visibly sharper text and edges. The 12 Mbps ceiling was
not close to binding for this animation, so a lower 8 Mbps default leaves ample
headroom while still allowing a detailed desktop or a keyframe burst to use
more bits.

HEVC 1080p60 also works on this phone at about 1.65 Mbps and 60 fps, but H.264
remains the default because the hardware HEVC decoder has a worse track record
at high resolutions on other devices. The quality dialog makes HEVC one tap
away.

### 1440p is not supported by this phone

Both `OMX.qcom.video.decoder.avc` and `OMX.qcom.video.decoder.hevc` reject
`MediaCodec.configure()` for 2560x1440 with `CodecException: Error 0xfffffc0e`.
This is a hardware size limit, not an app restriction:
`adb shell dumpsys media.player` reports
`size-range = "128x128-1920x1088"` for both hardware decoders. A 1440p30 request
fails exactly like 1440p60, so it is not a frame-rate or H.264 level limit.

The only 1440p-capable components are the software decoders
(`c2.android.avc.decoder`, `c2.android.hevc.decoder`). The H.264 software
decoder advertises a 2560x2560 size range but measures only **8-12 fps at
1080p**, so software 1440p would be a slideshow. The client now asks
`MediaCodecInfo.VideoCapabilities` for hardware-supported sizes and hides
presets above that limit; the fallback remains for saved profiles and test
extras. The raw capability excerpt is in
[`data/quality-2026-10-25/honor-codec-limits.txt`](data/quality-2026-10-25/honor-codec-limits.txt).

A 1440p desktop still helps when the **host** captures at 1440p and downscales
to a 1080p stream: the phone gets a high-quality resampling of the larger
source without a 1440p decode. That is the practical quality improvement on this
class of device, together with higher CQ and bitrate at 1080p. The app also
selects the hardware decoder that advertises the requested size rather than
trusting the platform default, so phones with both limited and larger hardware
decoders use the capable one.

### Refresh choices follow the active display

The quality dialog no longer uses a fixed 30/60/90/120 list. It combines 30/60
with the active panel's native modes and its current refresh rate, capped by
that rate. A 60 Hz phone offers 30/60, a 90 Hz phone offers 30/60/90, and a
144 Hz phone can offer 144 instead of a fixed 120 ceiling. Persisted settings
are clamped at launch; command-line extras remain a diagnostic override.
With the vendor setting on Auto/60 the Honor offers only 30/60; after selecting
High it offers 30/60/90.

The Honor is a 90 Hz panel, but its vendor setting was **Auto** (up to 90 Hz)
and the active mode stayed at 60. `dumpsys display` reported
`mRefreshRateChangeable=false`; `Surface.setFrameRate` could not switch it.
Selecting **Settings > Display & brightness > Screen refresh rate > High** and
cycling the screen changed the active mode to 90.00 Hz. The quality dialog then
showed `Display: 90 Hz` and offered 30/60/90. A 720p90 replay produced
90 arrived / 91 decoded / 90 presented fps with 0 stutters p50 and an 11.1 ms
PTS cadence. The earlier 60 fps result was vendor power/refresh policy and a
54-60 fps desktop source, not a 90 Hz hardware limitation.

A 120 fps H.264 replay decoded at 120, but a 90 Hz panel cannot present 120; a
120 Hz device is required for that. A 90 fps desktop request remains
source-limited when Chrome only produces 54-60 unique frames per second.

On Android 13, Honor's Auto policy ignored every app-level refresh request we
tested: `preferredRefreshRate`, `preferredDisplayModeId`, `Surface.setFrameRate`
(including `CHANGE_FRAME_RATE_ALWAYS`), and an `appCategory="game"` hint. The
window attributes were visible in `dumpsys window`, but the active mode stayed
at 60. The client now also votes through the Android 15 `View.requestedFrameRate`
ARR API on supported devices; it is a no-op on this Android 13 vendor stack.
The app does not use root, Shizuku, or secure-settings writes.

### 30 fps now delivers 30 fps

ScreenCaptureKit previously used `0.9 / fps` as its minimum frame interval for
every rate, so a 30 fps request actually delivered about 32.5 fps. The playout
clock then had to repeat or skip frames against its 30 fps grid. The host now
uses the exact interval at 30 fps and keeps the 90% headroom only at 60 fps and
above. The retest arrived, decoded, and presented 30 fps with 1 stutter/s p50
(11 p95) over a short 2.4 GHz run; the overshoot is gone, but the 30 fps 2:1
cadence still deserves a longer playout test.

### Sustained input did not degrade the pipeline

A 1080p60 CQ 84 stream with concurrent tap/swipe/key injection held 63 decoded
and 60 presented fps, 1-2 queued decoder frames, and zero stutters during the
steady-state sample. The adb `input` process storm itself shortened the captured
window to 18 s; no frame or audio drops appeared in that window.

### UDP fallback no longer mistakes a slow source for packet loss

A request for 90 fps from a 60 fps source previously completed only ~62% of the
expected frames and switched to TCP after three startup NACKs. The fallback now
requires at least 10 NACKs and repairs on 5% of media datagrams in the window.
The retest stayed on UDP at 60 fps. Genuine loss still produces far more NACKs
and trips the fallback.

## Changes made from these measurements

- Android: persisted stream quality (resolution, fps, bitrate, CQ, codec) and a
  toolbar dialog; intent extras for test runs.
- Android: hello carries the negotiated size, bitrate, and CQ instead of
  hardcoded 1280x720/6000/72.
- Android: MediaCodec in-flight depth is reported in receiver feedback, and
  logged as `dq`.
- Android: resolution presets are filtered by hardware decoder size, so 1440p
  is not offered on this phone; saved/extras still fall back safely. The
  decoder is chosen from hardware codecs that advertise the requested size
  instead of relying on the platform default.
- Android: 1080p60 H.264 CQ 84 8 Mbps is the fresh-install default; 720p60 and
  540p remain constrained-link presets.
- Android: frame-rate choices are derived from the active display's native
  modes and current rate, capped at that rate and allowed up to 240 fps;
  persisted values are clamped at launch.
- Android 15+: SurfaceView votes through `View.requestedFrameRate` for ARR-aware
  devices; the standard Surface/window requests remain for older devices.
- Rust ABR: decoder queue at or above 12 frames is a stress trigger after two
  reports; clean recovery allows up to 8 queued frames so 120 fps decoders can
  still recover. New unit tests cover both.
- macOS host: exact ScreenCaptureKit frame interval at 30 fps; 90% headroom is
  retained at 60 Hz and above.
- iOS: quality byte/preset, 90 fps, command-line overrides, and
  backward-compatible saved-host decoding. Frame-rate choices use the device
  maximum rather than a fixed 120 cap, and the host owns network ABR; the
  client QualityController now reacts only to decode/thermal pressure.
- Probe: `--host-clock-offset-ms` for unsynchronized host/PC clocks, and a
  decoder-queue summary.

## Limitations

- One Android device and one 2.4 GHz AP. Results will differ on 5 GHz, a
  congested channel, or a different SoC.
- 1440p was tested only on this phone; hardware decoders on newer devices may
  support it. The app now exposes that automatically through decoder
  capabilities.
- The Mac test source was not stable at 60 fps (53-60 observed), so 60 fps
  rows are partly source-limited. The 1080p120 replay clip isolated the phone
  decoder from the source.
- 90 Hz presentation was measured with a 90 fps replay (90/91/90). 120 Hz
  presentation is not possible on this 90 Hz panel.
- The vendor refresh setting was Auto/60 by default; it required High plus a
  screen cycle before the 90 Hz mode became active.
- No physical controller was attached; input testing covered touch, mouse
  gestures, and keyboard injection.
- PixelCopy barcode latency includes probe overhead. Use the camera procedure
  in `docs/verification/latency-and-fuzz.md` for a glass-to-glass number.

Raw probe JSON is in
[`data/quality-2026-10-25/`](data/quality-2026-10-25/).
