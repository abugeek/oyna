# Android stream smoothness: four defects between "connected" and "smooth"

Date: 2026-11-08. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the owner reported that the Android viewer "lags while watching a stream
from the PC, it is not smooth", and separately that the phone cannot use 5 GHz
so 1080p should still be reachable on 2.4 GHz. This records what was actually
wrong, in the order the measurements exposed it, and what is left.

Rig `abupc` (Windows 11, RTX 5070) hosted; viewer was the TFY-LX1 (Android 13,
1080x2388, 90 Hz panel, 2.4 GHz only, 802.11n, RSSI -59, channel 11). Motion
source was a scrolling page in Chrome, so the capture had something to send.

## Commits

| Commit | Defect |
|---|---|
| `c4f94de5` | The capture limiter halved the frame rate |
| `58bdbb58` | One lost packet was reported as up to four |
| `ec925305` | The policy judged a mode before the session had settled |
| `5c7bf52e` | A late arrival was treated as decode pressure |

## 1. The stream was running at 15 fps, not 30

`frames_sent` advanced ~153 per 10 s against a 30 fps target, and the viewer
reported `ptsgap=66.7` (66.7 ms = 15 fps). The cause was in
`crates/windows-host/src/capture.rs`: WGC already throttles through
`MinimumUpdateIntervalSettings`, and `on_frame_arrived` repeated the check with
a strict `elapsed() < interval`. Windows timers have ~15.6 ms granularity, so
WGC delivers a frame slightly before the interval elapses, the strict test
rejects it, and the next accepted frame is a whole interval later.

The limiter now only catches a frame rate the viewer changed after capture
started, reads the live `desired_fps` instead of the initial `fps`, and allows a
10 % early margin.

| | Before | After |
|---|---|---|
| `frames_sent` per 10 s | 153 | 297 |
| Host frame rate | 15.3 fps | 29.7 fps |
| Viewer `ptsgap` | 66.7 ms | 33.4 ms |

This was the dominant cause of "not smooth".

## 2. Loss was over-reported four times over

The host ABR logged `loss_per_mille=146` (14.6 %) while the receiver NACKed only
`nack_per_mille=24`. `Receiver::nack_candidates` added `request.indices.len()` to
`lost_packets` for every NACK it emitted, and the reassembler retries a NACK up
to `NackPolicy::max_requests` (4 on the adaptive policy), so one lost packet was
counted up to four times. Real loss was ~3.7 %.

That mattered twice: 146 per mille is above the ABR's 80 per-mille decrease
trigger, and `parity_for_loss` also reads it, so the inflated number drove FEC
parity to its maximum of 4 shards — extra airtime on an already congested
channel.

The reassembler now counts each packet the first time it goes missing and
exposes it through `take_newly_missing()`; `nack_requests` still counts every
request, so the NACK rate stays a separate signal. After the fix the ABR logged
no decreases at all, and retransmits settled at 1.2 % of packets.

## 3. The policy dropped 1080p to 540p 1.7 s into every session

`Policy::update` counted a stressed sample whenever `presented_fps` was below
95 % of target, and two consecutive stressed samples step the mode down. A
session starts with an empty jitter buffer, a cold decoder, and a keyframe that
costs several frame intervals, so the first samples always present far below
target. Measured: `policy start 1920x1080@30` at 08:47:16, `policy decode
960x540@30` at 08:47:22.

The policy now ignores measurements for `SETTLE_MS` (3 s) after the first sample
and after each mode change, and `resume_at` anchors the window too. That moved
the collapse from 1.7 s to 6.1 s but did not remove it, which exposed the next
defect.

## 4. A late arrival is not decode pressure

After the settle window the stream still walked down, because `presented_fps`
sat at 28-31 against a 30 fps target — the 95 % threshold is 28.5, so the
condition flickered — while `decode_queue` was 0-1 and `dropped_frames` was 0.
The decoder was idle; frames were simply arriving late.

`Measurements::arrival_gap_p95_ms` was carried by the caller and never read. A
gap of `NETWORK_LATE_GAP_MS` (120 ms) or more now marks the lag as
network-caused, and presentation cadence no longer counts as decode pressure.
The decoder's own evidence still does: `decode_queue` and `dropped_frames` are
unchanged, and the synchronous-decoder branch still uses its measured
percentiles. This matches the module's stated division of labour — the host ABR
owns the network response, the client policy owns resolution, frame rate and
codec.

Result: `streaming source ... width=1920 height=1080 fps=30` held for the whole
session, at 2.3 Mbps, with `pres` averaging 26 of 30.

## What is left, and why it is not a code defect

The remaining hitch is a ~300 ms arrival stall roughly every couple of seconds.
It is the radio path, not the pipeline:

| Evidence | Value |
|---|---|
| Host capture cadence (`ptsgap` max) | 33.8 ms — perfectly even |
| Host `dropped_frames` over 13 k frames | 4 |
| Plain ping, 1400-byte payload, 117 samples | p50 8 ms, p90 14 ms, **p99 333 ms** |
| Phone link stats | `channel_utilization_ratio=80`, `total_tx_retries=2491268` vs `total_tx_success=217200` |
| Scan on channel 11 | one AP at -63 dBm (the owner's own) |

A ping flood with no video involved reproduces the same 333 ms tail, so the
stall is in the 2.4 GHz path. A frame needs all of its packets, so ~1 % of
packets delayed 300 ms costs a few presented frames per second.

The jitter buffer is the only client-side lever, and it is a latency tradeoff
the owner controls through `maxJitterMs` (60-400 ms, default 150):

| `maxJitterMs` | `late` frames/s | `pgap` max (median second) | `a2r` (arrival to release) |
|---|---|---|---|
| 150 (default) | ~8 | 299 ms | 158 ms |
| 350 | 0.7 | 117 ms | 397 ms |

Raising it removes the late frames and most of the presentation gap but adds
~240 ms of latency, which is the wrong default for a remote-desktop and gaming
product. The default was left at 150 ms.

## Checks

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | clean |
| `cargo clippy -p oyna-transport -p oyna-windows-host -p oyna-policy --all-targets -- -D warnings` | clean |
| `cargo test --workspace --exclude oyna-tauri` | 1232 passed, 0 failed |
| `cargo test -p oyna-policy` | 33 passed, 0 failed |
| Android APK build + install | succeeds |
| On-device session | 1080p30 held, no policy step-down, no ABR decrease |

Each of the four fixes has a regression test that was confirmed to fail against
the old code:

| Test | Fails without the fix with |
|---|---|
| `a_healthy_thirty_fps_gap_does_not_lower_the_bitrate` | `left: Some(ArrivalGap), right: None` |
| `a_retried_nack_does_not_multiply_the_reported_loss` | `left: 2, right: 1` |
| `a_cold_session_does_not_step_down_before_it_settles` | `left: DecodePressure, right: Hold` |
| `a_late_arrival_does_not_cost_resolution` | "a late arrival at 3000 ms stepped the mode down" |

## Notes for the next session

- The rig's `master` stayed at `c4d5038a`; verification used the worktree
  `D:/tmp/oyna-p3`.
- Two `oyna-win-host.exe` processes are normal: the second is the WGC worker
  (`--wgc-worker`), not a stale duplicate.
- `android-client/build-native.sh` must be run before `gradlew assembleDebug`;
  the Gradle build does not rebuild the Rust libraries, so an APK can silently
  ship stale `.so` files.
- The deep link's `maxJitterMs` extra is read by `StreamQuality` but did not
  take effect on device; writing `shared_prefs/stream_quality.xml` through
  `run-as` did. Worth fixing if the setting is meant to be scriptable.

## Can this phone do 1080p60? No — and 60 fps was also blocked by a bug

The owner asked whether a fully stable 60 fps at 1080p is reachable on 2.4 GHz,
having seen Parsec do it. Two independent limits, one of them ours.

### The decoder cannot do 1080p60

`/vendor/etc/media_codecs*.xml` on the TFY-LX1 (Snapdragon 662, `bengal`)
declares exactly two hardware decoders, `OMX.qcom.video.decoder.avc` and
`.hevc`, both with:

```
<Limit name="size" min="128x128" max="1920x1088" />
<Limit name="blocks-per-second" min="64" max="244800" />
```

1920x1080 is 120 x 68 = 8160 macroblocks, so 244800 / 8160 = **30 fps**. That is
the vendor's own ceiling, not a policy choice. The only other decoders are
`c2.android.avc.decoder` and `OMX.google.hevc.decoder`, which are software; a
Snapdragon 662 will not sustain 1080p60 in software. 1080p60 is not reachable on
this device by any client.

The same budget does allow 720p60: 3600 macroblocks x 60 = 216000, under 244800.

### Our capability model threw away every 60 fps mode

`CodecCapability::supports` compared the requested frame rate against `max_fps`
globally, but `max_fps` is measured at `max_width` x `max_height`. The probe
reported `decoder limits H264: 1920x1080@30`, so `supports(1280, 720, 60)`
failed and the ladder held only 30 fps modes — the client could not stream at
60 fps at *any* resolution. Fixed in `63d2e9a1` by deriving a macroblock budget
from the three reported numbers.

`safe_start` for Balanced now takes the sharpest mode within its resolution cap,
so a desktop session still starts at 1080p30 rather than silently becoming
720p60. Latency keeps preferring frame rate, which is what makes Game mode reach
720p60.

### Measured: 720p60 works, and the radio is what limits it

Host side, 720p60 at CQ84: `frames_sent` advanced 600 per 10 s (60 fps),
`dropped_frames=0`, `retransmits` 2.6 % of packets, 2.5 Mbps.

Viewer side, 40 s at 720p60:

| Metric | 1080p30 | 720p60 |
|---|---|---|
| Presented fps (median second) | 26 of 30 | 42 of 60 |
| `stutter` per second (mean) | 2.28 | 1.08 |
| `ptsgap` (source interval) | 33.4 ms | 16.8 ms |
| `dlat` p90 (decode latency) | 40 ms | 74.5 ms |
| Frames fed -> presented | — | 93.4 % |
| `drop` | 0 | 0 |

So 720p60 presents 42-47 fps against 26 for 1080p30, with fewer stutters. It is
the smoother option, at the cost of sharpness.

The binding constraint is arrival, not decode: only ~47 of the 60 frames the
host sends reach the decoder each second, and 93.4 % of those are presented. The
missing frames are the ~300 ms radio stalls, which push frames past their
playout deadline.

Raising `maxJitterMs` from 150 to 350 at 720p60 barely moved it (`stutter` 1.08
-> 0.98, `pres` p50 42 -> 42) while adding ~100 ms of latency, because the
stalls exceed the buffer and the frames are dropped rather than merely delayed.

### The honest answer

A fully stable 60 fps at 1080p on this phone is not achievable: the hardware
decoder stops at 1080p30, and the 2.4 GHz path stalls for ~300 ms every couple
of seconds regardless of what the client does. The best available choices are
1080p30 (sharp, ~26 fps presented) or 720p60 (softer, ~44 fps presented). A
cleaner channel or a 5 GHz-capable phone would remove the stall; nothing in the
client can.

## The same host, the same algorithms, an iPhone 15 Pro Max

The owner asked whether the Android trouble is the 2.4 GHz link and the device,
or our connection algorithms. The iPhone answers it: same host, same code, same
session, a different radio and decoder.

Both devices were on the same subnet as the rig (`192.168.1.5`, Ethernet), the
iPhone at `192.168.1.8` and the Android at `192.168.1.10`.

### The network paths are not comparable

80 pings of 1400 bytes from the rig, no video involved:

| Path | p50 | p90 | p99 | max | over 100 ms |
|---|---|---|---|---|---|
| iPhone `192.168.1.8` | 2 ms | 4 ms | 8 ms | **8 ms** | 0 |
| Android `192.168.1.10` | 8 ms | 14 ms | 333 ms | **333 ms** | 1 |

The iPhone's path is clean to within 8 ms. The Android's has the ~300 ms tail
that this document already traced to the 2.4 GHz channel. The iPhone 15 Pro Max
can use 5 GHz and the TFY-LX1 cannot, so this is the band, not the code.

### The streams

| | iPhone 15 Pro Max | Android TFY-LX1 |
|---|---|---|
| Transport | TLS 1.3 (TCP) | OYN2 UDP |
| Mode | 1920x1080@30 | 1920x1080@30 |
| Presented fps | **30.0 of 30** | 26 of 30 |
| Dropped / skipped | 0 / 0 | 0 / 0 |
| Decoder resets | 0 | 0 |
| Reconnects | 0 | 0 |
| Decode p50 / p95 | **3.3 / 3.6 ms** | 39 / 74 ms (at 720p60) |
| Host `dropped_frames` | 0 | 0 |
| Host `retransmits` | 0 | 2.6 % of packets |

Five samples ten seconds apart were identical to two decimals, and the metrics
file's modification time tracked the clock, so the stream really is that steady.

### What this settles

Our algorithms are not the problem. The same host, the same policy, the same
pacing and the same ABR deliver a rock-steady 30 of 30 fps with zero drops to
the iPhone. The Android's shortfall comes from two things it owns:

1. **Its radio.** A 333 ms tail on 2.4 GHz costs frames that no client-side
   change can recover, because a frame that arrives after its playout deadline
   is gone.
2. **Its decoder.** 39 ms p50 against the iPhone's 3.3 ms, and 74 ms p90 at
   720p60 against a 16.7 ms budget. The vendor caps it at 1080p30 (see above).

The caveat is that the iPhone's clean path means this does not show how our
algorithms behave on a *bad* link — only that they behave well on a good one.
The Android numbers do show the degradation is controlled: the jitter buffer
grows, the ABR holds, nothing resets or reconnects.

## Two iOS defects found while setting this up

**Fixed (`b7734caf`).** The iPhone app died on the first presented frame with
`CAMetalLayerInvalidOperation: '-nextDrawable should not be called when using
CAMetalDisplayLink.'` — `DisplayLink` attached a `CAMetalDisplayLink` to the
layer the presenter draws into, and iOS 26 makes `nextDrawable()` on such a
layer a hard error. The link now syncs to its own offscreen layer.

**Open.** The iOS client's UDP receive path does not work against this host.
With `--udp` the host logs `paired session using authenticated OYN2 UDP` and
sends (`packets_sent` climbing, `retransmits=0`, `uplink_nacks=0`), but the
iPhone receives no video, `lastVideo` never advances, and `StreamEngine.tick`
throws `ClientError.timeout` after 10 s, so the session reconnects forever. The
Android client receives UDP from the same host, so the host's send path is fine;
the fault is in `UDPTransport`'s `NWListener` receive side. The measurements
above therefore used TCP for the iPhone.

Also noticed: `StreamMetrics.rttMilliseconds` reported 16669 ms on the iPhone,
which is not a plausible round trip and is worth a look.
