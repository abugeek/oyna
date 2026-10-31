# Android on 2.4 GHz: measurements, root causes, transport decision

Real hardware only: Honor TFY-LX1 (Android 13, Qualcomm `OMX.qcom.video.decoder.avc`,
60/90 Hz panel, 2.4 GHz-only Wi-Fi on channel 11, RSSI -49..-62 dBm, 96 Mbps)
receiving from a Mac mini on the same AP (the Mac is on 5 GHz Wi-Fi, ch 149).
Content: `scripts/latency-probe.html` (60 fps canvas animation plus a wall-clock
barcode) at 1280x720, H.264, TLS 1.3 + AES-GCM pairing.

> **2026-10-25 update.** A newer quality matrix tested 1080p60 and 1440p on the
> same phone with Bluetooth off. H.264 1080p60 CQ 84 held 60 fps at ~2.6 Mbps
> with 1-2 queued decoder frames; HEVC 1080p60 also held 60 fps. Both hardware
> decoders advertise a maximum of 1920x1088 and reject 1440p at 30 and 60 fps;
> the software decoders support the size but measure only 8-12 fps at 1080p.
> The client now hides unsupported presets and falls back for saved/extras.
> The phone was on the vendor **Auto** refresh setting, which kept the active
> mode at 60 Hz; selecting **High** and cycling the screen activated 90 Hz. A
> 720p90 replay then held 90/91/90 fps with 0 stutters p50. The quality dialog
> derives its frame-rate choices from the active display. A 120 Hz stream cannot
> be presented on this 90 Hz panel. The Bluetooth coexistence conclusions below
> still stand. See [`quality-matrix-2026-10-25.md`](quality-matrix-2026-10-25.md).

## How to measure

```bash
# on the machine the phone is attached to (adb on PATH), with the probe page open on the host
python3 scripts/android-stream-probe.py --seconds 40 --label run1 \
  --launch "--ez latencyProbe true" --json /tmp/run1.json --log-out /tmp/run1.log
```

- `OynaStats` (logged every second by the app) separates the pipeline stages:
  arrivals and arrival gaps, network queueing delay (one-way delay above the
  best recent frame), host PTS cadence (`hskip`), drops by reason, decoder
  latency (`dlat`), applied jitter buffer (`jb`), and presented frames
  (`pres`, `pgap`, `stutter`) from MediaCodec render callbacks.
- `--ez latencyProbe true` reads the barcode back from the presented surface
  four times a second. With the USB-measured phone/host clock offset this gives
  **host draw → phone surface** latency per sample. True glass-to-glass adds
  host compositing/scanout before capture and phone scanout after the latch
  (roughly one to two refreshes); the camera procedure in
  `latency-and-fuzz.md` remains the acceptance measurement.
- Ground-truth display cadence: `adb shell "dumpsys SurfaceFlinger --latency 'SurfaceView[dev.oyna.mobile/dev.oyna.mobile.MainActivity](BLAST)#N'"`
  (count consecutive present gaps of one refresh).
- Link checks: 10 Hz pings host→router, host→phone, phone→router in parallel.

## Results

Before = branch head d064405 (TCP default on 2.4 GHz, TextureView). Per-second
values, p50 across the run unless stated. Probe = host draw → phone surface.

| Configuration | arrived fps | presented fps | stutters/s | worst gap/s | probe p50 / p95 | audio dropped |
| --- | --- | --- | --- | --- | --- | --- |
| Before, TCP (default) | 54 | **27** | 8 | 271 ms | 184 ms / (reconnect-inflated) | 75% |
| Before, UDP forced | 34 | 23 | 9 | 260 ms | 186 / 380 ms | 43% |
| After (transport + decoder fixes), UDP, Bluetooth on, controller connected | 61 | 57 | 2 | 179 ms | 111 / 184 ms | 0% |
| After (same build), TCP forced, Bluetooth on | 60 | 48 | 2 | 273 ms | 124 / 284 ms | 0% |
| After (same build), UDP 720p30, Bluetooth on | 33 | 30 | 2 | 190 ms | 61 / 215 ms | 0% |
| Final build, UDP, Bluetooth on | 60 | 56 | 2 | 199 ms | 112 / 199 ms | 0% |
| Final build, UDP, Bluetooth off | 60 | 60 | 0 | 24 ms | **38 / 49 ms** | 0% |

SurfaceFlinger cadence, final build: Bluetooth off 125/125, 125/125, 125/126
frames on consecutive refreshes; Bluetooth on about 121/125 with 3-4-refresh
hitches at each radio outage.

Link characterization (10 Hz pings, no stream):

| Path | p50 | p95 | max | pattern |
| --- | --- | --- | --- | --- |
| Mac → router | 3.0 ms | 3.7 ms | 8 ms | clean (rules out AWDL on the Mac) |
| phone → router, Bluetooth on | 2.4 ms | 205 ms | 240 ms | every 3rd ping: ~200 ms every 0.6 s |
| phone → router, Bluetooth off | — | 27 ms | 30 ms | no spikes |
| Mac → phone | 4.4 ms | 100 ms | 162 ms | periodic, 22% lost |

720p60 H.264 needs ~2 Mbps. Throughput was never the limit; delivery timing was.

## Root causes, by impact

1. **Bluetooth/Wi-Fi coexistence on the phone.** With Bluetooth enabled, the
   shared 2.4 GHz radio is unavailable to Wi-Fi for ~200 ms every ~0.6 s, with
   or without the controller connected. `dumpsys bluetooth_manager` shows
   continuous LE scans from Google Play Services (Fast Pair `fe2c`, `fef3`,
   `fff6`) and the Honor system service (`fdee`, `fcf8`, vendor mode 1011).
   Turning off Google's "Scan for nearby devices" did not stop them; the
   Wi-Fi low-latency lock is active and does not help. No transport can
   deliver while the radio is away; this is the remaining limit with
   Bluetooth on.
2. **The UDP receiver amplified loss.** A 12 ms reorder grace (shorter than
   one repair round trip), no way to NACK a frame whose datagrams were all
   lost (a small P-frame is ~4 back-to-back datagrams, often one Wi-Fi
   aggregate), and a 4-frame in-flight window. Every loss became a keyframe
   request (122 in 37 s); every IDR is the most loss-prone frame. UDP
   completed 34 of 60 fps.
3. **TCP turns each outage into a head-of-line stall** plus retransmission
   backoff (worst gap 273-475 ms vs 205-230 ms on UDP with the same radio),
   and the paired TLS bridge queues stale frames instead of dropping them.
4. **Client presentation.** TextureView ignored the render timestamps, so the
   35 ms "jitter buffer" did nothing and bursts were shown as bursts (27 of 54
   fps presented). Decoder output was drained only after the next input. The
   Qualcomm decoder held ~6 frames (97 ms) because low-latency output was not
   requested. The adaptive clock initially moved the playout point
   continuously and rounded to vsync without hysteresis, each of which causes
   skips on a perfectly clean link. Frames dropped for decoder backlog broke
   the reference chain silently.
5. **A/V clock.** The macOS host stamped audio with raw host-clock time and
   video relative to the first frame; the shared playout clock re-anchored
   between the two timelines and dropped 43-75% of audio as late.

## What changed

Transport (`crates/oyna-transport`, shared by Android, iOS and the hosts; wire-compatible):

- Whole-frame NACK (`fec_group_id = 0xFFFF`, one index `0xFF`) for frame-id
  gaps and frames whose tail groups never arrived. Old senders ignore it.
- NACK retries paced by the measured NACK→repair RTT (`NackPolicy::adaptive`),
  reorder grace 60-150 ms sized to cover repairs, 32 in-flight frames,
  keyframe requests rate-limited to one per max(250 ms, 2×RTT).
- Sender: parity leaves 6 ms after its frame's data (burst-loss diversity),
  keyframes get at least 4 parity shards per group, media marked DSCP AF41
  (WMM video). The repair RTT is deliberately *not* reported to the ABR: it
  includes radio outages that a lower bitrate cannot fix and made the ABR cut
  resolution to 50%.

Android client:

- UDP on every band (2.4 GHz included); the loss watchdog still falls back to
  TCP when UDP is blocked or collapses. `--ez udp false` forces TCP.
- SurfaceView presenter (`--ez textureView true` keeps the old path),
  `Surface.setFrameRate(fps, FIXED_SOURCE)` so the 60/90 Hz panel matches the
  stream, vsync-aligned release with cadence hysteresis.
- Separate decoder output thread, `KEY_LOW_LATENCY` plus vendor low-latency
  keys (Qualcomm, HiSilicon, Exynos, Amlogic): decoder latency 97 → 13 ms.
- Adaptive playout clock: offset = best recent transit + jitter allowance,
  moved only in whole frames (grow on a late frame, shrink one frame after
  3 s calm, faster when grossly over-buffered), capped by `--ei maxJitterMs`
  (default 150). Audio follows the video mapping when the host's timelines
  match, otherwise keeps its own.
- Decoder backlog or a stalled input buffer flushes to the next keyframe and
  requests one instead of corrupting the picture.
- Wi-Fi `LOW_LATENCY` lock, 1 MB UDP receive buffer, per-second telemetry,
  barcode latency probe, and a one-time notice when repeated 150 ms+ stalls
  are detected (names Bluetooth when it is on).

macOS host: audio PTS rebased onto the video timeline; `build.sh` signs with
`OYNA_CODESIGN_IDENTITY` so Screen Recording/Accessibility grants survive
rebuilds.

## Transport and profile decision

| Situation | Transport | Profile | Why |
| --- | --- | --- | --- |
| Any Wi-Fi band, UDP reachable | OYN2 UDP, AES-GCM, FEC 10+2 (keyframes +4), parity spread 6 ms, NACK with whole-frame repair | 1080p60 H.264 CQ 84; 720p60 on a congested link | best quality at ~2.6 Mbps in the 2026-10-25 matrix |
| UDP blocked or <80% frames completed for 3 s | TLS/TCP fallback | 1080p60 or 720p60 | correctness over latency |
| Bluetooth needed (controller) on a shared-antenna phone | UDP, jitter cap 150 ms (raise with `maxJitterMs` to trade latency for fewer hitches) | 720p60 | 30 fps does not hide 200 ms outages and doubles each hitch |
| Controller not needed | turn Bluetooth off | 1080p60 | probe 38/49 ms p50/p95 at 720p60, no stalls |

1080p60 H.264 CQ 84 is sustainable on this phone and radio (~2.6 Mbps) with
Bluetooth off; 720p60 remains the fallback on a congested link or with
Bluetooth coexistence. The limit on this phone is the Bluetooth coexistence
duty cycle, not 2.4 GHz capacity. Lowering resolution or frame rate does not
help with it.

## Recommendations for 2.4 GHz users with shared-antenna phones

- Without a controller: turn Bluetooth off while streaming.
- With a controller: a USB-C wired controller (OTG) avoids Bluetooth entirely.
  Over Bluetooth, expect a brief hitch roughly every half second on phones
  whose firmware gives LE scanning long radio slices.

## UDP uplink NACKs (2026-10-24)

NACKs from paired clients now travel as sealed OYN2 datagrams to the host's
sender port when the host sets `helloAck` byte 24 bit 0 (design and security
rules in `macos-host/PROTOCOL.md`, "UDP uplink NACKs"). Each NACK is sent twice;
the host's replay window drops the second copy.

Rig: same Honor phone on 2.4 GHz (2462 MHz), Bluetooth on, 720p60 H.264,
`--ez latencyProbe true --ez udpFallback false` (pins UDP video so the
client's loss heuristic cannot switch a run to TCP), 40 s per run, one APK for
all runs. TCP-NACK runs use the previous host build, which does not advertise
the flag; that also checks the fallback on real hardware (`unack=0`).
`rrtt` = the receiver's smoothed NACK→repair RTT, sampled once a second (new
`OynaStats` field, `repair_rtt_ms` in the probe JSON).

| Run | NACKs (UDP) | repair RTT p50 / p95 | queue delay p95 (median of per-second) / p95 | presented fps | stutters/s | probe p50 / p95 |
| --- | --- | --- | --- | --- | --- | --- |
| A2, TCP NACKs | 75 (0) | 23 / 35 ms | 159 / 179 ms | 56 | 2 | 111 / 203 ms |
| A3, TCP NACKs | 153 (0) | 18 / 31 ms | 162 / (one 17 s clock artifact after a host restart) | 56 | 2 | 111 / 203 ms |
| B, UDP NACKs | 77 (77) | 24 / 28 ms | 162 / 184 ms | 57 | 2 | 115 / 206 ms |
| B2, UDP NACKs | 172 (172) | 24 / 28 ms | 158 / 192 ms | 54 | 2 | 95 / 202 ms |

Host log for run B: 76 NACKs accepted, 78 datagrams rejected (3 punch bytes
and the replayed second copies), so the uplink lost almost nothing here.

Reading: the repair-RTT tail tightens (p95 28 ms in both UDP runs against
31-35 ms over TCP); medians are unchanged. Queue delay is set by the ~200 ms
Bluetooth outages and is the same within run-to-run noise (per-second medians
158-162 ms in every run; the tail moved by 5-13 ms, less than the spread
between runs of one build). The Mac reported a locked session during these
runs, but the probe read live frames throughout, so the numbers are valid for
an A/B; a run on an unlocked Mac with more repetitions would tighten the tail
comparison.

## Not yet done

- Camera glass-to-glass p95 against the agreed ≤ 80 ms target. Probe p95 is
  49 ms with Bluetooth off; host compositing plus phone scanout should add
  roughly 25-40 ms. That is borderline, so the camera run decides.
- Receiver reports (ABR feedback) and the iOS and Tauri clients' NACKs still
  use TCP; they could use the same sealed uplink.
- Opus audio: done, see below.
- `StreamingUITests.testNearbyHostDiscovery` fails on iOS simulator both with
  and without these changes (UI scroll assertion); all streaming tests pass.

## Opus audio over OYN2 UDP

Negotiated per session (capabilities `audioCodecs`, control 21 value 2; see
`macos-host/PROTOCOL.md`). The macOS host encodes 48 kHz stereo Opus, 20 ms
frames, 96 kbps target, with AudioToolbox on the capture queue. With UDP active
the frames travel as OYN2 type-10 datagrams sealed with the session's AES-GCM
key, and gaps are repaired by audio NACK (`fec_group_id 0xFFFE`, 64-frame host
cache, 320 ms receiver hold). Android decodes with MediaCodec `audio/opus` and
keeps the existing playout clock and silence gap-fill. Old clients and the
Windows host stay on PCM.

Rig as above, Bluetooth on, 2.4 GHz channel 11, 45 s runs, a music-like test
signal playing on the Mac. `audio dropped` = late + overflow + network-lost
packets as logged by `AudioPlayer`; `akbps` = codec payload (Opus bytes or PCM).

| Run | Audio path | akbps p50 | audio dropped | repairs |
| --- | --- | --- | --- | --- |
| Old host + old APK | PCM, TLS/TCP | 1573 | 144 / 2144 (6.7%) | (TCP) |
| New host + old APK | PCM, TLS/TCP (negotiated `pcm`) | 1558 | 153 / 1953 (7.8%) | (TCP) |
| New host + new APK | Opus, OYN2 UDP, AES-GCM | 59 | **0 / 2000 (0%)**, 0 lost | 335 of 1981 frames NACK-repaired, 62 NACKs |
| New host + new APK, `--ez udp false` | Opus, TLS/TCP | 59 | 0 / 1800 (0%) | (TCP) |
| New host `--audio-redundancy 1` + new APK | Opus, OYN2 UDP | 59 | 0 / 2000 (0%) | 206 repaired |

The host log reports 57-59 kbps of Opus for this signal (VBR under the 96 kbps
target); with OYN2 and AES-GCM headers that is about 100 kbit/s on the wire,
against ~1.6 Mbit/s for PCM. About 17% of frames fall inside a Bluetooth
coexistence outage; all of them were repaired in time. One frame of redundancy
removes 40% of the repairs but loss here is bursty, so NACK remains necessary
and the redundancy default stays 0 (`--audio-redundancy` keeps it available).

The runs above had the Mac's screen locked, so the host captured a static
lock screen. The video check and a second audio comparison were repeated with
the screen unlocked and the probe page animating, alternating builds back to
back (old = f8dcf4a host and APK, new = Opus build), 45 s each:

| Run | arrived fps | presented fps | stutters/s | probe p50 / p95 | akbps | audio dropped |
| --- | --- | --- | --- | --- | --- | --- |
| new, round 1 | 60 | 56 | 2 | 111 / 192 ms | 58 | 0 / 2000 (0%) |
| old, round 1 | 60 | 57 | 2 | 114 / 185 ms | 1542 | 520 / 2120 (24.5%) |
| new, round 2 | 60 | 55.5 | 2 | 111 / 205 ms | 58 | 0 / 1800 (0%) |
| old, round 2 | 60 | 56 | 2 | 112 / 204 ms | 1542 | 516 / 1916 (27%) |

Video does not regress: presented fps, stutters and probe latency are within
run-to-run noise. With live video competing for the 2.4 GHz link, PCM over
TLS/TCP dropped a quarter of its audio as late during Bluetooth outages; Opus
over UDP dropped none.

With the UDP-uplink NACK branch merged, audio NACKs (group `0xFFFE`) are sealed
and sent over the same UDP uplink as video NACKs, and an audio repair counts as
an answer for the uplink's give-up logic. Merged build, same rig, 45 s x 2:
60 fps arrived, 56.5-57 presented, 1.5-2 stutters/s, probe 116-119 / 195-207 ms,
audio 0 / 3800 dropped (0 lost, 72 of 1991 frames repaired in the second run);
the host accepted 193 uplink NACKs.
