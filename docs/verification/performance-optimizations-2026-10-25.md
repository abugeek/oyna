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

## Audio buffer and A/V diagnostics

The audio writer lead is now tied to the latency profile: 60 ms for low
latency, 90 ms for balanced, 120 ms for smooth. It was previously a fixed
120 ms. The playout target still comes from the shared video timeline, so this
only reduces the amount of audio buffered ahead of the playhead; it does not
change the scheduled A/V time.

The HUD/log now report `aq` (queued audio), `at` (the latest packet's target
relative to now), and audio late/drop counters. On the 2.4 GHz Honor run at
balanced 90 ms, audio settled around 100-125 ms queued with zero late/drop/
overflow/lost packets. The previous 120 ms lead produced roughly 150 ms.
Packets whose target is already slightly in the past are written immediately;
the 250 ms late-drop guard still protects genuinely stale audio.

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
- The existing synchronous decode/sample-buffer path is already backlog-free;
  the remaining copies are in Annex-B splitting/length-prefixing and sample
  creation.

## macOS capture

- ScreenCaptureKit now requests `.best` capture resolution on macOS 14+ before
  scaling to the negotiated stream size. This preserves source detail for
  1080p/1440p downscales instead of accepting WindowServer's reduced capture
  choice.
- Existing low-latency settings remain: 420v bi-planar buffers, no B-frames,
  no temporal layers, `MaxFrameDelayCount=0` where accepted, 0.9 frame
  interval above 30 fps, and hardware CQ with data-rate limits.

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
  audio settled at 99-126 ms (`aq`), target lead (`at`) near 0/-20 ms, with
  `dropped=0 late=0 overflow=0 lost=0` over the run.
- iOS Simulator build: successful.
- macOS host release build: successful; signed host restarted and held
  1080p60 at 60 fps / ~1.8 Mbps with no ABR resolution changes in a two-minute
  live run.

## Remaining optimization candidates

1. **Android input packet allocation.** Pointer moves create a `ByteBuffer`,
   header, and packet object per event. A reusable outbound buffer with an
   owned copy at enqueue would reduce GC at 120 Hz. At roughly 8 KB/s of input
   this is a smaller win than the receive path above.
2. **iOS Annex-B/sample copies.** `AnnexB.split`, `lengthPrefixed`, and
   `CMBlockBufferReplaceDataBytes` copy each access unit. A persistent
   length-prefixed buffer and block-buffer reuse could reduce allocations.
3. **Host replay/sender copies.** The Swift encoder callback copies compressed
   data into the Rust command queue by design; a bounded shared buffer protocol
   would need careful lifetime work.
4. **Dynamic stream frame-rate profile.** 60 fps idle and 90/120 during
   interaction is implementable through host control 3, but on this Honor the
   panel remains at 60 in the vendor Auto mode regardless of the request;
   prioritize it for devices whose OEM honors app refresh votes.
