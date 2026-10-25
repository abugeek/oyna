# Android video quality matrix - 25 October 2026

## Summary

Measured on a real Honor TFY-LX1 over a 2.4 GHz Wi-Fi link against the macOS
ScreenCaptureKit host. 1080p60 is viable on this phone with both H.264 and HEVC,
and H.264 CQ 84 is the best quality-per-bit setting observed. 1440p is not
decodable by this SoC at all. 90/120 fps could not be validated end-to-end
because the phone was fixed at a 60 Hz display mode and the Mac test page only
produced about 54-60 unique frames per second, although a 120 fps replay clip
arrived and decoded at 120 fps.

Fresh Android installs now default to **1080p60, H.264, CQ 84, 8 Mbps**. The
previous 720p60 default remains a preset and is still the right choice on a
congested link.

## Test setup

| Component | Configuration |
|---|---|
| Host | Apple M4 Mac mini, macOS 27.0.1, 2560x1440 @ 120 Hz display |
| Capture | ScreenCaptureKit, H.264/HEVC VideoToolbox hardware, constant quality |
| Network | Wi-Fi 2.4 GHz channel 11 (2462 MHz), RSSI -54 dBm, 96 Mbps link |
| Phone | Honor TFY-LX1, 1080x2388 panel, active mode **60 Hz** (`mRefreshRateChangeable=false`) |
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
| 1080p90 | H.264 | 72 | 6 M | 60/60/60 | 1408/1731 | 1/2 | - | Source-limited; 33 stutters/s, stayed UDP |
| 1440p60 | H.264 | 72 | 6 M | fallback | 1363/1665 | 1/2 | 162 ms | Decoder rejected 1440p, stream restarted at 1080p |
| 1440p60 | HEVC | 72 | 6 M | 0/0/0 | 2171/2459 | 0/0 | - | Decoder rejected 1440p |
| 720p120 | H.264 replay | - | 6 M | 120/120/60 | 1352/1469 | 2.5/7 | - | 120 decoded; display fixed at 60 Hz |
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
The old client retried a keyframe forever and showed a black screen. The client
now stops after two configure failures, renegotiates at 1080p, and persists the
working size. If 1080p also fails it steps down to 720p.

This is a per-device limitation, not a host or network limit: the host encoded
and sent 1440p at 60 fps normally.

### 90/120 fps was display- and source-limited

The phone's panel has 90 and 60 modes, but `dumpsys display` showed the active
mode fixed at 60.00 Hz with `mRefreshRateChangeable=false`; `Surface.setFrameRate`
could not switch it. The Mac test page also produced only ~54-60 unique frames
per second in Chrome, so a 90 request produced 60 fps and 33 stutters/s even
though no packets were missing. Requiring real NACK pressure before the UDP to
TCP fallback kept the session on UDP in the retest.

A 120 fps H.264 replay clip proved the rest of the path: 120 fps arrived and
decoded, with decoder queue p50 2.5 / p95 7, but SurfaceFlinger presented only
60 fps because the display was fixed at 60 Hz. High-refresh support therefore
requires both an active 90/120 Hz display mode and source content that actually
updates at that rate. The quality dialog filters frame-rate choices to the
active display.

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
- Android: 1440p/1080p decoder rejection falls back instead of retrying
  keyframes forever.
- Android: 1080p60 H.264 CQ 84 8 Mbps is the fresh-install default; 720p60 and
  540p remain constrained-link presets.
- Android: frame-rate choices are limited to the active display rate.
- Rust ABR: decoder queue at or above 12 frames is a stress trigger after two
  reports; clean recovery allows up to 8 queued frames so 120 fps decoders can
  still recover. New unit tests cover both.
- macOS host: exact ScreenCaptureKit frame interval at 30 fps; 90% headroom is
  retained at 60 Hz and above.
- iOS: quality byte/preset, 90 fps, command-line overrides, and
  backward-compatible saved-host decoding. The host owns network ABR; the
  client QualityController now reacts only to decode/thermal pressure.
- Probe: `--host-clock-offset-ms` for unsynchronized host/PC clocks, and a
  decoder-queue summary.

## Limitations

- One Android device and one 2.4 GHz AP. Results will differ on 5 GHz, a
  congested channel, or a different SoC.
- The Mac test source was not stable at 60 fps (53-60 observed), so 60 fps
  rows are partly source-limited. The 1080p120 replay clip isolated the phone
  decoder from the source.
- The phone was fixed at 60 Hz, so 90 Hz presentation was not measured.
- No physical controller was attached; input testing covered touch, mouse
  gestures, and keyboard injection.
- PixelCopy barcode latency includes probe overhead. Use the camera procedure
  in `docs/verification/latency-and-fuzz.md` for a glass-to-glass number.

Raw probe JSON is in
[`data/quality-2026-10-25/`](data/quality-2026-10-25/).
