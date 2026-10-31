# ADR: Capability- and measurement-driven streaming policy

- Status: Accepted for initial implementation
- Date: 2026-10-25
- Owners: Oyna streaming clients and hosts

## Context

The clients currently choose a fixed operating point from hardcoded defaults:

| Client | Resolution | FPS | CQ | Bitrate ceiling | Codec |
|---|---|---|---|---|---|
| iOS/iPadOS | 720p | 60 | 72 | 20 Mbps | HEVC |
| Android | 1080p | 60 | 84 | 8 Mbps | H.264 |
| macOS host | 1440p | 120 | 72 | 80 Mbps | HEVC |
| Windows host | 1440p | 120 | 72 | 80 Mbps | HEVC |

Those numbers were tuned at different times, against different devices and
networks. The result is config drift: the iOS default caps resolution at 720p
while allowing a 20 Mbps ceiling, so it can look soft and still spend heavily
on high-motion content. Android, tuned later against a real phone and a 2.4 GHz
link, landed on 1080p, CQ 84, 8 Mbps.

The same drift exists in the metrics. Android's HUD shows video-payload Mbps;
iOS shows total transport ingress including audio, FEC parity, and headers. The
numbers are not comparable even when the stream is identical.

Adding another default per platform, or a table per device model, does not
scale. Devices vary by decoder limits, display refresh, thermal behavior, link
quality, content, and host encoder. A model-name lookup would need an
unbounded number of entries and would still be wrong for the same device on a
different network.

## Decision

Replace fixed defaults with one policy that computes the operating point at
runtime from four inputs:

1. **Capabilities** - what the decoder, display, and encoder can actually do,
   queried from platform APIs.
2. **Intent** - what the user is optimizing for (save data, balanced, quality,
   latency).
3. **Measurements** - what is happening now (decode time, drops, queue depth,
   loss, NACK rate, RTT, arrival gaps, thermal state, low-power mode).
4. **Constraints** - host encoder limits, display refresh, bitrate bounds.

The policy never keys on a device model. Device variance is handled by
capability ranges and closed-loop feedback, not by templates.

## Goals

- One implementation of the decision logic, shared by iOS/iPadOS, Android,
  macOS, Windows, and the Tauri client.
- A small, bounded set of operating points. No per-model matrix.
- A safe start for unknown devices, with fast ramp-up and immediate fallback.
- One metrics contract so cross-platform comparisons are valid.
- A user-facing UI of three or four intents, not raw resolution/fps/CQ/bitrate
  knobs. Advanced controls remain available for diagnostics.

## Non-goals

- Choosing the best point from a full rate-distortion search. The policy is
  rule-based and conservative; it does not need to find the global optimum.
- Replacing the host's existing network ABR. The host keeps ownership of
  bitrate, FEC parity, and the resolution cap driven by receiver reports.
- Encoding or decoding in Rust. The policy only returns a mode; platform code
  still owns capture, encode, decode, and render.

## Capabilities

Capabilities are ranges and feature flags, not identities:

```rust
struct CodecCapability {
    hardware: bool,
    max_width: u16,
    max_height: u16,
    max_fps: u16,
}

struct Capabilities {
    display_hz: u16,
    h264: Option<CodecCapability>,
    hevc: Option<CodecCapability>,
}
```

Platform adapters fill these from:

- Apple: `VTIsHardwareDecodeSupported`,
  `VTDecompressionSessionCanAcceptFormatDescription`,
  `UIScreen.maximumFramesPerSecond`, `ProcessInfo.thermalState`,
  `isLowPowerModeEnabled`.
- Android: `MediaCodecInfo.VideoCapabilities` supported width/height/frame-rate
  ranges, `Display.Mode`, hardware-accelerated flags. `DecoderCapabilities.kt`
  already probes part of this.
- Hosts: encoder limits (NVENC or VideoToolbox), display size and refresh,
  capture cadence.

If a capability API over-reports, the measurement loop detects the resulting
decode pressure and steps down. Measurement is the source of truth; the
capability query only prevents obviously impossible attempts.

## Intent

Intent is a weight, not a tuple. The initial implementation uses four intents:

| Intent | Optimizes | Ladder bias |
|---|---|---|
| `Saver` | bandwidth and battery | drop resolution before frame rate |
| `Balanced` | sharp desktop text, stable motion | drop frame rate before resolution |
| `Quality` | maximum detail on a strong link | resolution first, then frame rate |
| `Latency` | minimum input-to-photon delay | keep frame rate, drop resolution |

The intent profiles choose a CQ target and a bitrate ceiling. Those numbers are
policy parameters, reviewed and tested, not per-device defaults:

| Intent | CQ | Ceiling |
|---|---|---|
| `Saver` | 72 | 4 Mbps |
| `Balanced` | 84 | 8 Mbps |
| `Quality` | 84 | 20 Mbps at 1080p, 30 Mbps at 1440p |
| `Latency` | 72 | 8 Mbps |

The ceiling is not a target. A constant-quality encoder spends only what the
scene needs; a static desktop stays far below it. The 1440p rungs get a larger
ceiling because the same CQ needs more bits at four times the pixel count. The
host's ABR still owns the actual network target and may lower it below the
ceiling.

## Operating-point ladder

The policy builds a small ladder from capabilities and intent. A typical set:

- `Quality`, 60 Hz: 1440p60, 1080p60, 1440p30, 1080p30, 720p60, 720p30
- `Balanced`, 60 Hz: 1080p60, 1080p30, 720p60, 540p60, 720p30, 540p30
- `Latency`, 120 Hz: 1080p120, 720p120, 1080p60, 720p60, 540p60, 720p30, 540p30
- `Saver`, 60 Hz: 720p60, 540p60, 720p30, 540p30

The ladder is sorted by pixel rate (pixels times frames per second), not by
resolution alone. A 1D ladder that puts 1440p30 before 1080p60 can step from
1440p30 to 1080p60 and increase decode work by 13%; the measured client then
backslides instead of recovering. Cost ordering makes every down-step cheaper.
Intent still chooses the mode set, CQ, ceiling, safe start, and equal-cost
tie-break (resolution for desktop, frame rate for Latency).

Every entry is filtered by decoder support and by display refresh. A 30 Hz
display removes 60/120 fps entries. A decoder that cannot do 1440p removes
those entries. Unsupported modes never reach the encoder.

The ladder order encodes the intent trade-off:

- `Balanced` steps 1080p60 -> 1080p30 before dropping to 720p60.
- `Latency` steps 1080p60 -> 720p60 before dropping to 30 fps.
- `Saver` steps 720p60 -> 540p60 before dropping to 30 fps.

This is a handful of generic operating points, not a device table.

## Control loop

The policy starts at a safe point and moves one rung at a time:

1. **Start** at 1440p30 for `Quality` (so a capable device gets the sharper
   desktop immediately), 1080p60 for `Balanced` and `Latency`, and 720p60 for
   `Saver`. If that is unsupported, choose the nearest supported mode. The
   ladder's cost ordering makes the next `Quality` recovery rung 1440p60, not
   1080p60.
2. **Evaluate** once per second:
   - Decode p50 above 80% of the frame budget **and** p95 above the budget, or
     p95 above the budget with presented fps below 95% of the target. p95
     alone is usually scheduler jitter.
   - Decoder queue above 12 frames.
   - More than 3 dropped or 5 late frames in the interval.
   - Thermal state `Serious` or `Critical`, or low-power mode.
   - Network stress (loss/NACK) blocks upward moves but does not directly
     change resolution; the host ABR owns the bitrate.
3. **Step down** after two consecutive stressed samples (thermal and low-power
   may step down immediately):
   - Thermal: reduce frame rate to 30 first, then resolution.
   - Decode pressure: follow the intent ladder (frame rate first for
     `Balanced`/`Quality`, resolution first for `Latency`/`Saver`).
4. **Recover** after ten clean seconds, one rung at a time, and only after a
   cooldown following a down-step. A failed higher mode is not retried
   immediately; this prevents oscillation.
5. **Change intent** rebuilds the ladder and returns to the safe start for that
   intent.

The host's existing `AbrController` remains the network-side owner. The client
policy never fights it over bitrate: the host may lower the cap, and the client
chooses within it. The client only changes resolution/fps when local decode,
queue, or thermal evidence says the current mode is not sustainable.

## 1440p tuning

The 1440p rungs were measured on the real hardware matrix: iPad Air M3 AV1
decode at 1440p60 was 3.9 ms p50 / 4.4 ms p95, the iPhone 15 Pro Max A17 Pro
held 1440p60 at 4.1 ms p50 / 4.8 ms p95, and the Mac mini M4 native presenter
sustained 1440p60 with zero failures. On that evidence `Quality` starts at
1440p30 and climbs to 1440p60 after clean samples, instead of starting at
1080p60 and waiting for a climb.

At 1440p60 over OYN2/UDP, a requested 80 Mbps session sent about 31 Mbps of
video and 47 Mbps total including FEC, headers, and retransmits. On the same
desktop content over TCP, the iPhone held 1440p60 at a 20 Mbps ceiling with
19.5 Mbps of video, RTT 26.5 ms, and zero drops or reconnects. The `Quality`
ceiling is therefore raised to 30 Mbps only for the 1440p rungs; the host ABR
still reduces the target on loss or RTT. TCP avoids the FEC/header overhead
and is the safer choice when 1440p must be reliable.

## Metrics contract

Every platform reports the same fields:

```text
video_mbps, audio_mbps, fec_overhead_mbps, total_ingress_mbps
decode_p50_ms, decode_p95_ms
arrived_fps, presented_fps
dropped, late, skipped
rtt_ms, loss_ppm, nack_ppm, arrival_gap_p95_ms
decode_queue, playout_queue
thermal_state, low_power
mode_id, reason
```

`video_mbps` is payload only; `total_ingress_mbps` includes headers, FEC, audio,
and control. The HUD shows both, so Android and Apple numbers are comparable.
`reason` explains every mode change and is logged with the trace.

## Testing

- Unit tests for the policy with deterministic synthetic profiles:
  slow decoder, weak 2.4 GHz link with burst loss, 30/60/90/120 Hz panels,
  thermal throttle, low-power mode, static desktop, high-motion content.
- Trace replay: record measurements and decisions from real sessions, replay
  them through the policy, and assert it does not oscillate or pick an
  unsustainable mode.
- Shadow mode: run the policy on real devices, compute decisions, log them
  without applying them, and compare with the current behavior.
- Only after shadow-mode review does the policy become the source of truth.

## Migration

1. Add the shared `oyna-policy` crate with pure types, the ladder, the
   controller, and simulated tests. No production behavior change.
2. Add capability adapters: VideoToolbox on Apple, MediaCodec on Android,
   encoder/display on hosts.
3. Unify the metrics contract and HUD.
4. Run shadow mode on iPad and Android; compare decisions with the current
   defaults.
5. Switch defaults to the policy and remove per-platform quality numbers.
6. Collapse the UI to intent presets plus Advanced diagnostics.

## Alternatives considered

- **Per-device template table.** Rejected: unbounded, stale, and wrong when the
  same device changes network or thermal state.
- **One fixed tuple for all devices.** Rejected: too conservative for capable
  devices, too aggressive for weak decoders and links.
- **Host-only ABR.** Rejected: the host cannot see client decode time, thermal
  state, or presentation drops. Network adaptation alone cannot prevent a
  decoder backlog.
- **Client-only adaptation.** Rejected: the client cannot see pre-repair loss,
  NACK pressure, or encoder queue. It would fight the host's ABR.
- **User-facing raw knobs.** Rejected as the primary UX: most users cannot map
  resolution/fps/CQ/ceiling to a good result. Keep them under Advanced.

## Risks and mitigations

- **Oscillation.** Hysteresis, minimum dwell, cooldowns, and a failed-mode
  memory.
- **Capability APIs lie.** Measurement-driven fallback; never trust a codec's
  advertised maximum without decode evidence.
- **Policy changes regress a device.** Trace replay and shadow mode before
  enabling; keep an Advanced override and a kill switch.
- **Metric noise.** Use p95, require consecutive samples, and ignore static
  scenes when evaluating arrival gaps.
- **Intent numbers become new hardcoding.** Keep them few, generic, reviewed,
  and independent of device identity. They are policy parameters, not
  templates.

## Open questions

- Should `Balanced` prefer 1080p30 over 720p60 on a weak link? The ladder says
  yes for text sharpness; games may disagree. `Latency` covers that case.
- Should quality climb test 1440p30 before 1440p60? It does today, as a safe
  intermediate. Confirm with trace replay.
- What is the default intent for a first connection: `Balanced` or
  `Latency`? Proposed: `Balanced`.
- Do we need a content hint (desktop vs game) to choose the ladder bias
  automatically, or is intent enough?
- Where should the shared policy live for Apple clients: a Rust crate behind
  the existing FFI, or a Swift implementation generated from the same spec?
  Proposed: Rust crate behind FFI, matching the transport integration.

## Implementation status (2026-10-26)

- `crates/stream-policy` (`oyna-policy`) implements capabilities,
  intent, a cost-monotonic ladder, the controller, failed-mode backoff, and 21
  simulated tests. Workspace tests pass.
- The iOS client reports video-only and total ingress Mbps, decode p50/p95,
  presented fps, decoder queue, and the policy decision in its existing
  diagnostics JSON.
- `crates/oyna-transport/src/policy_ffi.rs` exposes the policy through a
  narrow C ABI. `docs/ios-client/Sources/Transport/StreamPolicy.swift` maps
  VideoToolbox display/codec capabilities and measurements across the boundary.
- Automatic quality is the iOS default. The form exposes `Saver / Balanced /
  Quality / Latency`; manual resolution/fps/CQ/bitrate moved under Advanced.
  Launch-argument tests keep manual settings by default.
- Live apply:
  - fps changes go through host control 3 and do not reconnect;
  - a geometry or codec change raises `PolicyReconnect`, the session updates
    settings and reconnects, and `Policy::resume_at` restarts the policy at the
    chosen mode with better modes blocked for the backoff. This prevents the
    reconnect itself from resetting the policy to its optimistic start.
  - Android uses the same C ABI through a JNI adapter; a geometry change calls
    the existing session restart path and resumes at the new mode.
- Android parity:
  - `DecoderCapabilities.limits` supplies MediaCodec hardware ranges,
    `PolicyCapabilities.current` supplies display/thermal/low-power state, and
    the Stream quality dialog exposes the same four intents. Manual controls are
    disabled while Automatic quality is on.
  - Automatic Android mode starts on H.264 because the measured quality matrix
    found it the best 1080p60 default; the manual codec picker still exposes
    HEVC.
  - MediaCodec is pipelined: feed-to-output latency is not a throughput budget.
    The Android adapter leaves decode percentiles at zero and lets presented
    fps, drops, and queue depth drive pressure instead.
- Trace replay: `cargo run -p oyna-policy --example replay -- <trace>`
  prints every mode change. `crates/stream-policy/traces/` contains paired
  Apple/Android traces for a clean 1080p60 session and a lagging session. Both
  platforms hold 1080p60 when clean and step to 1080p30 at the same threshold.
- Real 2.4 GHz loss trace: five minutes, channel 11, RSSI -48 dBm, 96 Mbps
  link, with a concurrent 200 MB TCP download contending for the same airtime.
  The policy stepped 1080p60 -> 1080p30 within seconds, then 720p60 -> 540p60
  -> 720p30 -> 540p30 under sustained contention, and began recovering to
  720p30 near the end. Replaying the captured 297 samples reproduces the same
  sequence within a few seconds. The trace is
  `crates/stream-policy/traces/android-2.4ghz-loss.json`; the capture converter
  is `scripts/android-policy-trace.py`.
- The Windows host completes a keyframe's parameter sets from its cache
  instead of sending a partial set, which could leave a client waiting forever
  for a decodable IDR.
- Measured on an iPad Air 11-inch (M3), iPadOS 27.0.1, over Wi-Fi:
  - `Balanced` held `1920x1080@60 HEVC CQ84 8 Mbps`, 60.5 fps, decode
    p50 6.9 ms / p95 11.0 ms, video 3.5 / total 6.1 Mbps, zero drops and
    reconnects.
  - `Quality` started at 1080p60, climbed to 1440p60, then fell back to
    1080p60 after the measured decode budget was exceeded. The two geometry
    changes were controlled reconnects; the final run held 57 fps, decode
    p50 7.0 / p95 20.0 ms, zero dropped frames.
  - Honor TFY-LX1, Android `Balanced`, Windows NVENC host: policy start
    `1920x1080@60 H.264 CQ84 8 Mbps`; 60 arrived / 60 presented fps, 0
    stutters, 0 drops, 1 queued decoder frame, `hold`. The same policy stepped
    the earlier HEVC and synthetic-latency runs to 1080p30, which showed the
    live fps and geometry paths working.
- A/V sync, Honor TFY-LX1 with a Windows host, 1080p60 H.264 over Wi-Fi:
  - Android logs `OynaAvSync` once per second. It maps AudioTrack's
    hardware timestamp back through the written packet ranges to the host PTS
    that is audible at that instant, and compares it with two video
    references: the frame whose submitted render timestamp covers the sample
    instant, and the last `onFrameRendered` callback.
  - The render callback lands 1-2 frames after scanout (50-85 ms at 30 fps),
    so an offset measured against it looks ~50 ms better than reality. The
    schedule-based reference is the one that matches the screen.
  - Before tuning, audio sat 180-210 ms behind the display reference with a
    ~235 ms device queue. AudioTrack's buffer was 100 ms, the writer kept it
    full, and `writeEndNs` started one buffer ahead of the playhead, so
    packets were never paced; `write()` blocked and the writer stayed behind
    for the whole session.
  - The host now stamps audio with the WASAPI endpoint's render time
    (`IAudioCaptureClient::GetBuffer` QPC position) instead of the drain time,
    which moved PTS ~23 ms earlier. On the client, writes are paced against
    the queue that AudioTrack's presentation timestamp reports, a track is
    recreated when a startup burst leaves the device buffer over-deep, and
    packets that are already past their slot are skipped.
  - Result over a two-minute run: offset p50 -38 ms (p05 -62 ms, p95 -14 ms)
    against the display timeline (-13 ms against the mixer head), 53-81 ms
    queued inside AudioTrack, two track resyncs at startup and none after,
    0.43% of packets skipped as late, zero host drops. For reference, the
    first measurement in this investigation was -180 to -210 ms, but that
    used the render callback, which reads ~50 ms better than the screen;
    the reference-independent numbers are the queue depth (~235 ms then,
    53-81 ms now) and the write time (-67 ms late then, +17 ms ahead now).
- A/V sync, iPad Air 11-inch (M3), iPadOS 27.0.1, same Windows host, H.264
  1080p60 8 Mbps, Opus/UDP, two-minute run:
  - `OynaAvSync` maps the `AVAudioPlayerNode` render position back through
    the scheduled buffers to the host PTS audible at the hardware output (the
    player node's presentation latency plus the session output latency), and
    compares it with the frame the
    `AVSampleBufferRenderSynchronizer` timeline says is on screen. The same
    fields are written to `stream-metrics.json`.
  - Result: offset p50 -14 ms (p05 -17 ms, p95 -9 ms), 10 ms reported output
    latency, 87 ms queued in the player node, 60.6 fps, decode p50 6.7 /
    p95 7.8 ms, zero audio drops, lost frames, or reconnects.
- Reconnect timeline bug (found while streaming YouTube): the audio capture
  thread outlives a client session, but each session creates a new epoch. A
  render-time anchor from the previous session left the audio PTS 456 s behind
  `now` while video stayed current, so the client periodically dropped audio
  buffers (70 in 14 minutes, roughly one every 12 s). The old drain-time stamp
  always matched `now` and masked this. The fix accepts the frame-count
  extrapolation only while the render anchor is within ±100 ms of it, and
  drops pending audio plus resets the clock when the session epoch changes.
  After it: zero drops and zero loss over a minute at 1440p and at 1080p.
- Wi-Fi note (same iPad): 1440p60 HEVC made the host's ABR drop from 20 to
  12-15 Mbps, with 11% retransmits and two VideoToolbox resets per minute;
  1080p60 HEVC at 12 Mbps held 59.9 fps with zero resets, drops, or reconnects
  (RTT 19 ms). The link, not the decoder, is the limit for 1440p here.
- Encoder quality profile (Windows host, `--encode-quality`): the default
  profile is latency-first NVENC P3 with low-latency tuning and CBR under a
  two-frame VBV. That is the wrong trade for desktop text, and the CQ value a
  client requests is not used by the Windows host at all. The quality profile
  selects P6 with high-quality tuning and VBR (average at the negotiated
  bitrate, 1.5x peak, six-frame VBV). Encode time rises from ~2.4 ms to
  ~9.5 ms, still inside one 60 fps frame. Use it when text legibility matters
  more than the last few milliseconds.
- Shadow tuning: p95 alone is scheduler jitter. The policy now steps down when
  decode p50 is above 80% of the budget and p95 exceeds it, or when p95 exceeds
  the budget and presented fps is below 95% of target. A 10 ms median with a
  21 ms p95 and every frame presented should not halve the frame rate.

## Decision log

- 2026-10-25: Proposed. Shared Rust policy crate, four intents, runtime
  capability probing, measurement-driven ladder, unified metrics, shadow mode
  before enabling.
- 2026-10-26: Accepted for initial implementation. iOS automatic quality,
  intent-only UI, live fps/bitrate controls, controlled geometry reconnects,
  host parameter-set completion, and cost-monotonic ladders.
- 2026-10-26: Ladder ordering changed to pixel-rate cost. The previous
  resolution-major order could step from 1440p30 to 1080p60 and increase
  decode work while claiming to recover.
