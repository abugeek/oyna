# Performance hardening - 25 October 2026

This pass targeted measurable CPU, allocation, and quality regressions rather
than adding more settings. It is not a claim that every path is optimal; the
remaining hot spots are listed at the end.

## Host ABR: do not degrade for static content

A static desktop can legitimately produce only a few video packets per second.
The old ABR used the p95 inter-packet gap as congestion even when the report
contained almost no media, so a locked/static screen could step the resolution
ladder down to 50% for no reason.

`ReceiverReport` now needs at least **50 video packets** in a report before its
arrival-gap or decoder-backlog tails can count as media stress. Clean/recovery
and resolution stress are also gated on that media floor. Loss/NACK/RTT can
still lower bitrate, but cannot drop resolution from an idle report.

Tests added:

- `idle_reports_do_not_step_resolution`
- `sparse_static_reports_hold_resolution_and_recovery`
- `arrival_gap_with_real_media_still_steps_down`

The existing resolution ladder, decoder-backlog, and clean-recovery tests still
pass. Full transport suite: 97 passed.

## Android allocation and jitter hot spots

- `PlaybackClock.percentile()` copied and sorted a 300-element array on every
  frame (twice per frame in some paths). Delay-variation samples now live in a
  1 ms bucketed histogram, so p97/p99 lookups are allocation-free and linear in
  the fixed bucket count instead of sorting the whole window per frame.
- The UDP receive loop allocated a new `DatagramPacket` for every datagram. It
  now reuses one packet object.
- JNI ingest is length-aware and zero-copy on the Kotlin side: the loop passes
  its reusable receive buffer plus the valid length, and JNI pins that array
  with `ReleaseMode::NoCopyBack` instead of converting it to a new Rust `Vec`.
  This removes the per-datagram `ByteArray.copyOf` plus JNI array conversion
  from the 60/90/120 fps receive path.
- The Android native receiver was rebuilt for x86_64 and arm64-v8a; the new
  `(J[BI)I` JNI signature was installed and exercised at 1080p60 with no link
  or ingest errors.
- Audio now uses a dedicated `THREAD_PRIORITY_AUDIO` playback thread, a
  low-latency `AudioTrack` performance mode, and game usage attributes. Silence
  gap filling reuses one scratch buffer instead of allocating per gap.
- The vsync aligner and MediaCodec render callback thread now run at
  `THREAD_PRIORITY_DISPLAY`; the decoder output thread was already maximum
  priority.
- The histogram rounds samples down to 1 ms. This is well inside the 4 ms
  playout margin; a 1 ms bucket can only make the shrink target more
  conservative, never less.

## Android latency profile and live diagnostics

The Stream quality dialog now has a persisted **latency vs. smoothness** profile
that controls the adaptive playout clock, not the encoder:

- Low latency: 70 ms jitter ceiling, 20 ms initial playout delay.
- Balanced: 150 ms ceiling, 35 ms initial delay (default).
- Smooth: 300 ms ceiling, 50 ms initial delay.

The existing `maxJitterMs` intent override is still honored and now also
persists. This gives a clean-link user a lower-latency option without making a
2.4 GHz user tune build flags or external settings.

Frame-rate-only changes now use host control 3 (`frameRateControl`) and update
the playout clock, SurfaceFlinger cadence, telemetry target, and next handshake
without reconnecting. A bitrate-ceiling-only change uses control 2. This matches
the control paths iOS and the Windows viewer already used, works on both the
macOS and Windows hosts, and avoids a keyframe/recovery cycle for simple
30/60/90 or 2.4 GHz bitrate adjustments.

Android now also uses control 3 automatically: power-save, severe thermal
status, or a UDP quality window with real repair pressure (<95% completed and
enough NACKs) sheds the host to 30 fps for the duration of the constraint. A
source-limited static screen does not trigger it because it has no NACK
pressure. The configured rate is restored after the constraint clears.

A compact on-device HUD is available from a long-press of the status text or
`showStats`. It reports source and target fps, arrival/presentation counts,
stutters, bitrate, arrival gap, queueing, decode latency, jitter buffer,
decoder queue, and UDP/NACK counters. Tapping hides it; long-pressing copies the
snapshot to the clipboard for a bug report.

The HUD immediately exposed a real source-rate issue on the test Mac: a static
screen can make ScreenCaptureKit deliver only 51-57 completed frames while the
client still targets 60 fps. The resulting 16.7/33.3 ms PTS gaps show up as
`hskip`, `pgap`, and `stutter` even though network loss is zero. That is a
source cadence/cadence-conversion problem, not packet loss; the next useful
optimization is either host-side frame repetition/steady capture pacing or
client-side source-rate adaptation.

## Source-rate adaptation (host cadence finding)

The HUD's `src`/`target` split showed a second cadence class: a mostly static
Mac desktop makes ScreenCaptureKit deliver only ~51-59 complete frames even
when the client asks for 60. Those are not lost packets; the source has fewer
unique frames and the display holds the previous one.

Two host-side repetition designs were prototyped and deliberately not kept:

- Forwarding `.idle` callbacks with the cached frame pushed the stream to
  ~62 fps and could not be bounded without dropping real frames.
- A timer-owned pacer (latest frame or 4 bounded duplicates) starved the
  capture queue on this host: encoded output fell to 13-24 fps, ABR stepped
  down to 960x540/1 Mbps, and `capture source` still reported ~54 complete
  frames. It was reverted rather than shipped as a regression.

The client now adapts to the measured source instead:

- `src` is computed from PTS over the telemetry window and shown in the HUD.
- The adaptive playout quantum uses the measured source interval when it is
  within 2x of the target, so a 50-55 fps source is not treated as a 60 fps
  stream with constant missed slots.
- The presentation stutter threshold becomes `2 * source interval` once the
  source is more than 5% slower than target. A 50 fps source's expected
  33 ms cadence is therefore not reported as a 60 fps stutter; a real >2x
  source gap still is.
- A source-limited screen with no NACK pressure does not trigger adaptive FPS
  or ABR resolution drops.

On a 1080p60 session with `src=52-58`, this reduced HUD `stutter` from 4-6 per
second to 0-1 while leaving the host at 1080p and ~1.8 Mbps.

## Audio buffer and A/V diagnostics

The audio writer lead is now tied to the latency profile: 60 ms for low
latency, 90 ms for balanced, 120 ms for smooth. It was previously a fixed
120 ms. The playout target still comes from the shared video timeline, so this
only reduces the amount of audio buffered ahead of the playhead; it does not
change the scheduled A/V time.

The HUD/log now report `aq` (queued audio), `at` (the latest packet's target
relative to now), and audio late/drop counters. On the 2.4 GHz Honor run at
balanced 90 ms, audio settled around 138-151 ms queued (down from the
200-280 ms bursts seen before the reset/catch-up changes) with zero
late/drop/overflow/lost packets.

Two reconnect/cadence failures found during this pass are fixed:

- Host restart resets the stream PTS to zero. Telemetry now detects that
  backward jump and clears its baseline/arrival/presentation windows, so
  `qdelay` no longer shows a bogus ~190,000 ms for ten seconds.
  `ptsgap` no longer freezes at `-` for the rest of the session.
- Audio now discards a single packet whose target jumps more than 2 s from
  now and resets the AudioTrack, instead of writing seconds of silence. The
  late-drop guard is now 150 ms rather than 250 ms, so a PTS burst cannot
  leave audio permanently ~200 ms behind video.

`at` near zero confirms the audio is being submitted at its target rather than
being intentionally shifted to match a large video pipeline delay. If a future
host shows a persistent large positive `at`, that is a host audio/video clock
offset and should be fixed at the host timestamp source, not by trimming the
client buffer blindly.

`at` near zero confirms the audio is being submitted at its target rather than
being intentionally shifted to match a large video pipeline delay. If a future
host shows a persistent large positive `at`, that is a host audio/video clock
offset and should be fixed at the host timestamp source, not by trimming the
client buffer blindly.

## iOS decoder and capture

- VideoToolbox now explicitly enables hardware-accelerated decoding and sets
  `kVTDecompressionPropertyKey_RealTime`, avoiding software fallback where a
  hardware decoder exists and preventing latency-oriented lookahead.
- iOS simulator builds remain valid because hardware acceleration is requested,
  not required.
- The synchronous decode/sample-buffer path is backlog-free. The access-unit
  path now parses Annex-B in place and writes AVCC lengths plus NAL payloads
  directly into the `CMBlockBuffer` VideoToolbox consumes. It no longer builds
  `[Data]`, then a length-prefixed `Data`, then copies that into the block
  buffer. The helper is shared in `OrchardStreamCore`; keyframes still split
  only for parameter-set extraction. The iOS Simulator build succeeds with the
  new path. The macOS native client now uses the same helper and avoids its
  previous per-frame `[NalUnit]` + `Data` + `CMBlockBufferReplaceDataBytes`
  path; non-keyframe frames no longer split at all.

## macOS capture

- ScreenCaptureKit now requests `.best` capture resolution on macOS 14+ before
  scaling to the negotiated stream size. This preserves source detail for
  1080p/1440p downscales instead of accepting WindowServer's reduced capture
  choice.
- Existing low-latency settings remain: 420v bi-planar buffers, no B-frames,
  no temporal layers, `MaxFrameDelayCount=0` where accepted, 0.9 frame
  interval above 30 fps, and hardware CQ with data-rate limits.

## Host sender retained-buffer handoff

The macOS sender path no longer allocates an encoded-frame `Data` or copies it
into a Rust `Vec`. The encoder writes parameter sets, start codes, and NAL
payloads directly into a retained `CMBlockBuffer`. `Server` passes that block's
pointer and a release callback through `opv2_sender_send_frame_borrowed`;
Rust's command queue owns one strong reference and invokes the callback exactly
once when the frame is sent, evicted by the bounded queue, or dropped on close.

The contract and its failure paths are covered by tests:

- `borrowed_frame_releases_once_on_eviction_and_close`
- existing queue-eviction, keyframe, and closure tests
- FFI invalid-handle/empty-frame paths release before returning
- full transport suite: 98 tests passed

Live macOS host run: 1080p60 session, 20+ seconds of 50-58 fps source frames,
no crash, and host RSS stayed at ~47.3-47.7 MB (no retained-frame leak). The
remaining copy is the required AVCC→Annex-B staging write from VideoToolbox
output into the block buffer; there is no Data allocation or Rust queue copy.

## Opt-in host cadence pacer

The opt-in `--steady-cadence` path now has a second implementation that passes
a live encoded-FPS invariant:

- ScreenCaptureKit submits the newest frame to a dedicated pacer queue.
- A strict `DispatchSourceTimer` (zero leeway, `.strict`) marks the target
  cadence. The earlier timer was being coalesced to 8-16 ticks/s.
- Encoding runs on a second dedicated queue, so encoder latency cannot starve
  the timer.
- Repeated frames are copied into a `CVPixelBufferPool`; VideoToolbox never
  receives the same pixel buffer concurrently.
- `emitted - encoded < 4` bounds the encoder backlog.
- A `ProcessInfo` latency-critical activity prevents App Nap timer throttling.
- The pacer stops after four intervals without a real frame, so a static screen
  does not encode forever.

Live proof at 1080p60 Expo/UDP:

- 60 fps target: `pacer ticks=60-61 emitted=... encoded=... fps=60`, host
  stream 59.8-60.1 fps.
- Live quality change to 30 fps: `fps=30`, ticks 30-31, encoded 30.0 fps.
- Live change back to 60: ticks 60-61, encoded 60.0 fps.
- `emitted` and `encoded` stayed equal; no ABR step-down or TCP fallback.
- The feature remains opt-in because copying duplicates costs host CPU and the
  client's presented-frame count on a static desktop did not improve beyond the
  source-aware path. The direct/source-aware mode remains the default.

## Windows host parity

The Windows NVENC host now advertises `frameRateControl` and applies control 3
live:

- `CaptureFlags` carries `desired_fps`.
- The capture loop recalculates its frame deadline every iteration, so static
  desktop re-encode pacing follows the new rate immediately.
- NVENC is rebuilt when width, height, bitrate, or fps changes; it reuses the
  last converted texture and forces a keyframe, preserving the existing ABR
  behavior.
- Control 2 already reconfigured bitrate/resolution; control 3 now does the
  same for frame rate instead of only logging "next connection".
- The host already logs capture/encode fps, encode milliseconds, ABR
  decisions, parity, and resolution; capabilities tests now assert
  `frameRateControl=true`.

The Windows Graphics Capture fallback still receives fps at worker start; the
default DXGI path is the live-reconfigure target.

## Verification

- `cargo test -p orchardpane-transport --lib`: 97 passed.
- Android `:app:assembleDebug`: successful.
- Android native `cargo ndk` build for x86_64 and arm64-v8a: successful.
- Android 1080p60 live run after the zero-copy JNI and histogram changes:
  60 arrived / 59-62 decoded / 58-61 presented, zero stutters after the first
  warm-up second, and 16-22 ms display latency.
- Android 720p60 live run: 60 arrived / 60 decoded / 59-60 presented, zero
  stutters, 12-16 ms display latency after warm-up, and no NACKs.
- Latency profiles and the live HUD were exercised at 1080p60. The HUD showed
  the host's static-screen source rate (51-57 fps) alongside the 60 fps target,
  making the resulting cadence gaps visible without packet loss. Balanced
  (150 ms) remains the default because it absorbs that cadence variance better
  than the 70 ms profile.
- Live frame-rate control was exercised from the quality dialog: changing
  1080p60 to 1080p30 updated the host capture to 29.4 fps without a reconnect,
  updated the status and HUD target, and kept the session connected.
- Live bitrate control was exercised the same way: changing the ceiling from
  8000 to 4000 kbps logged `encoder bitrate -> 4000 kbps` on the host while
  frame counters continued without a reconnect. The measured CQ bitrate stayed
  near 1.8 Mbps because the ceiling was not the active constraint.
- Adaptive FPS was exercised with `dumpsys battery unplug` plus power-save mode:
  the client logged `adaptive fps 30 (powerSave=true, thermal=0,
  networkPressure=false)`, the host dropped to 29.3-29.5 fps, and restoring
  normal power returned the host to ~60 fps, all on the same connection.
- Audio lead reduction from 120 ms to 90 ms was exercised at 1080p60: queued
  audio settled at 138-151 ms (`aq`), target lead (`at`) near 0/-20 ms, with
  `dropped=0 late=0 overflow=0 lost=0` over the run.
- Source-rate adaptation was exercised against the same static Mac source:
  `src=52-58` at `target=60`, with HUD stutters reduced from 4-6/s to 0-1/s
  and no ABR resolution drop.
- A host restart was exercised while streaming: telemetry and audio reset to
  the new PTS timeline; the next windows showed normal ~9-16 ms queue delay
  instead of the former ~190,000 ms baseline error, and audio resumed without
  a multi-second silent backlog.
- iOS Simulator build with the single-copy AVCC block-buffer path: successful.
- Windows host `cargo check`, release build, and 22 unit tests: successful.
- Windows live NVENC validation on the RTX 5070 host: Android connected at
  1080p60 over OPV2/UDP, capture/encode held 60 fps with ~2.1 ms average encode
  time and zero stutters. A quality-dialog change logged the control-3 request,
  rebuilt NVENC at 30 fps (encode ~30.0 fps, capture pacing still ~58-60), and a
  second change restored 60 fps. No reconnect or dropped sender frames occurred
  during the transitions.
- macOS host release build: successful; signed host restarted and held
  1080p60 at 60 fps / ~1.8 Mbps with no ABR resolution changes in a two-minute
  live run.
- Retained-buffer sender handoff: 98 transport tests passed; live 1080p60
  macOS run had no crash and host RSS stayed ~47.3-47.7 MB from 33 s to 1:24.
- Opt-in pacer live validation: 60 fps target emitted/encoded 59-60 fps;
  live 60→30→60 quality changes produced 30.0 and 60.0 encoded fps with
  `emitted == encoded` and no ABR step-down.
- Post-change 2.4 GHz matrix (static Mac source, source-aware playout):
  - 540p60: 60 arrived/presented, 0 stutters, ~16.7 ms p50 decode latency
  - 720p60: 60 arrived/presented, 0 stutters, ~18.9 ms p95 decode latency
  - 1080p30: 30 arrived/presented, 3 stutters from the 30/60 cadence, ~30 ms p50 decode latency
  - 1080p60: 61 arrived/60 presented, 0 stutters, ~20 ms p50 decode latency
  - No NACK storms, TCP fallback, or ABR resolution drops; audio queues 30-124 ms.

## Remaining optimization candidates

1. **Android input packet allocation.** Pointer moves create a `ByteBuffer`,
   header, and packet object per event. A reusable outbound buffer with an
   owned copy at enqueue would reduce GC at 120 Hz. At roughly 8 KB/s of input
   this is a smaller win than the receive path above.
2. **Pacer cost/presentation.** The opt-in pacer now meets its encoded-FPS
   invariant, but duplicate-buffer copies cost host CPU and the static-desktop
   presented count still reflects SurfaceFlinger's handling of identical
   frames. Decide whether to enable it by default only when the source is
   actively changing, or keep it diagnostic.
3. **Dynamic stream frame-rate profile.** Controls 2/3 are now live on Android
   and Windows, with automatic thermal/power/repair-pressure shedding on
   Android. A fully automatic interaction-aware 60/90/120 policy still depends
   on OEM refresh behavior (this Honor stays at 60 in Auto).
