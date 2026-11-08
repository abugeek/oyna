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
