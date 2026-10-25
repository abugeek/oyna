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
  frame (twice per frame in some paths). It now sorts into a reusable scratch
  array, removing the per-frame allocation while keeping the same percentile
  behavior.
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
- The playout clock still uses a sorting percentile. A histogram/quantile ring
  is the next step if profiling shows it matters relative to decode/render.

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
- Android 1080p60 live run after the zero-copy JNI change: 60 arrived / 59-62
  decoded / 59-62 presented, no ingest or link errors.
- iOS Simulator build: successful.
- macOS host release build: successful; signed host restarted and held
  1080p60 at 60 fps / ~1.8 Mbps with no ABR resolution changes in a two-minute
  live run.

## Remaining optimization candidates

1. **Android input packet allocation.** Pointer moves create a `ByteBuffer`,
   header, and packet object per event. A reusable outbound buffer with an
   owned copy at enqueue would reduce GC at 120 Hz. At roughly 8 KB/s of input
   this is a smaller win than the receive path above.
2. **PlaybackClock quantiles.** The scratch buffer removed allocation, but the
   shrink path still copies and sorts a 300-sample window once per frame. A
   bucketed histogram would make the p97/p99 lookups allocation-free and
   constant-time; validate the 1 ms bucket granularity against the existing
   adaptive behavior first.
3. **iOS Annex-B/sample copies.** `AnnexB.split`, `lengthPrefixed`, and
   `CMBlockBufferReplaceDataBytes` copy each access unit. A persistent
   length-prefixed buffer and block-buffer reuse could reduce allocations.
4. **Host replay/sender copies.** The Swift encoder callback copies compressed
   data into the Rust command queue by design; a bounded shared buffer protocol
   would need careful lifetime work.
5. **Dynamic stream frame-rate profile.** 60 fps idle and 90/120 during
   interaction is implementable through host control 3, but on this Honor the
   panel remains at 60 in the vendor Auto mode regardless of the request;
   prioritize it for devices whose OEM honors app refresh votes.
