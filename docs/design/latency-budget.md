# Latency budget and per-stage observability

Status: WS-13a (Rust host + Tauri viewer). WS-13b (Swift/Kotlin clients) reads
this document for the stage names, clock rules, and aggregation window.

This document defines the latency stages end to end, how each is measured, how
the numbers are aggregated, and what the wire carries. The goal is that two
different implementations cannot disagree about what `encode_us` means or which
clock it is measured against.

## 1. Stage model

A frame is captured once, encoded once, sent once, received once, reassembled
once, decoded once, and presented once. Each stage is measured separately so a
regression can be attributed instead of hidden inside a single
glass-to-glass number.

| # | Stage name | Definition | Clock | Measured by | Cross-machine? |
| --- | --- | --- | --- | --- | --- |
| 1 | `capture_us` | Frame acquisition on the host: the GPU copy from the desktop/duplication texture into the encoder input texture. | Host monotonic | Host capture thread | No, host-local |
| 2 | `encode_us` | Host encoder submission through a finished access unit (NVENC picture result or WMF encode call). | Host monotonic | Host capture thread | No, host-local |
| 3 | `send_us` | Host packetisation, parameter-set prefixing, and queue hand-off to the transport writer. | Host monotonic | Host sink thread | No, host-local |
| 4 | `recv_us` | Viewer socket read of one complete frame payload (TCP) or the readiness + `recv_from` pair (UDP). Header wait time is excluded. | Viewer monotonic | Viewer reader task | Yes, on another machine |
| 5 | `reassemble_us` | Viewer reassembly work: receiver ingest of a datagram plus the reorderer push that releases the frame. | Viewer monotonic | Viewer reader task | Yes, on another machine |
| 6 | `decode_us` | Viewer decode call until a decoded frame is available (`VideoDecoder` output callback). | Viewer monotonic | Viewer UI | Yes, on another machine |
| 7 | `present_us` | Viewer draw/present after decode. Canvas2D path: requestAnimationFrame dispatch to the end of `drawImage`. | Viewer monotonic | Viewer UI | Yes, on another machine |

Rules that both WS-13a and WS-13b must follow:

* Only stages 1-3 are measured on the host. Stages 4-7 are measured on the
  viewer. A number is never merged from two clock domains unless it is labelled
  as an estimate.
* `send_us` is CPU queue time, not network transit. Network transit is derived
  from the timing packet's host capture/send timestamps and the viewer receipt
  time, using the ping/pong offset below.
* Stage durations are stored and transmitted as microseconds in a `u32`
  (saturating at `u32::MAX`). Values are rounded down from `Duration::as_micros`.
* A window with no sample reports `samples: 0` and zero percentiles. The UI must
  render that as `n/a`, never as `0.0 ms`.

## 2. Frame identity

The frame identity is the existing OPV1 presentation timestamp, `pts_us`:

* The host already assigns it as `capture_host_us - session_epoch_us`, and the
  same value appears in both the `video` payload and the `timing` payload.
* WS-13a does not add a frame ID to `video` or `timing`. All stages are joined
  on `(session, pts_us)`; the viewer keeps only a bounded map of pending
  timestamps.
* `pts_us` is relative to the session epoch, so it is stable across a clockwise
  clock adjustment and never needs to be interpreted as wall time.

## 3. Clock domains and offset

Each machine has its own monotonic clock. Host timestamps are not comparable to
viewer timestamps without an offset. The offset is estimated the same way NTP
estimates it, from the existing ping/pong exchange:

```
t0 = client send time      (client monotonic)
t1 = host receive time     (host monotonic)
t2 = host send time        (host monotonic)
t3 = client receive time   (client monotonic)

rtt    = (t3 - t0) - (t2 - t1)
offset = ((t1 - t0) + (t2 - t3)) / 2
```

`offset` converts a host timestamp into the viewer's clock domain:
`host_time - offset`. With that conversion the viewer can derive:

```
transit_us = client_receipt_us - (send_host_us - offset)
capture_age_us = client_receipt_us - (capture_host_us - offset)
```

The offset is kept from the sample with the lowest RTT (not the most recent
sample), which minimises the error caused by queueing asymmetry. A sample is
discarded if `rtt < 0` or if it is older than the current best RTT. The same
rule is implemented in `StreamMetricsState::record_pong` and must be copied by
WS-13b.

Cross-machine labels: `capture_us`, `encode_us`, and `send_us` are host-clock
durations. They are exact durations in the host clock, but the viewer displays
them as **host est.** because it learned them from the host over the network
and cannot verify that the host measured them for this exact frame. `recv_us`,
`reassemble_us`, `decode_us`, and `present_us` are viewer-local and are shown
as **viewer**. Any stage whose clock domain differs from the viewer's is marked
`estimated: true` in the IPC payload.

## 4. Sampling and aggregation

* Tracing samples one frame in 60 by default. The interval is
  `HostArgs.latency_sample`, exposed as `--latency-sample <n>` (clamped to
  `1..=600`; `0` behaves as `1`). The viewer uses the same default sampler.
* The unsampled path is one relaxed atomic increment plus an `is_multiple_of`
  check in `Sampler::should_sample`. It does not allocate, lock, or read a
  clock. The criterion bench reports its real cost: 3.9 ns per unsampled frame
  on this machine (RTX 5070 desktop, Ryzen 7 9800X3D, `cargo bench -- --quick`),
  well under the 50 ns target. For scale, a histogram record is 3.6 ns (viewer,
  `Histogram`), 7.9 ns on the host's atomic window, and a full seven-stage
  snapshot is 29.8 ns; none of those run on the unsampled path.
* Every frame updates a lock-free `AtomicHistogram` per stage on the host, and a
  `Histogram` per stage on the viewer. Recording is one atomic increment per
  stage; it is safe to do for every frame.
* Histograms are fixed size: 192 log-spaced buckets covering 1 µs to about 67 s.
  A value is counted in a bucket covering at most ~12.5 % of its own size and
  percentiles report that bucket's upper bound. This bounds memory and keeps
  the snapshot `Copy`; it is deliberately not a reservoir sample.
* The window rotates once per second. The host rotates in the sink when a frame
  arrives more than one second after the last rotation, logs one
  `orchardpane::latency` line, and keeps the snapshot for the next timing
  packet. The viewer rotates when the UI polls
  `get_orchard_stream_metrics` (once per second while the HUD is visible).
* Percentiles are nearest-rank over the bucket counts: `p50`, `p95`, and `p99`.
  The window length is reported as `window_ms` (`1000`).

Per-frame tracing events are `DEBUG` and carry `pts_us` plus the stage
durations. The one-second summary is `INFO`. Neither is emitted per frame at
`INFO`, and neither writes to stdout; the crate uses `tracing` only.

## 5. Wire format

Decision: **reuse `TYPE_TIMING`; do not add a packet type and do not change the
`video` frame layout.** The timing payload is extended compatibly:

| Length | Contents |
| --- | --- |
| 24 bytes | Legacy payload: PTS, host capture time, host send time, capture-to-send estimate. |
| 40 bytes | Legacy prefix plus `capture_us`, `encode_us`, `send_us`, one reserved `u32`. |
| 80 bytes | 40-byte prefix plus the last completed one-second host window: capture/encode/send p50/p95/p99 and the frame count. |

The host sends the 80-byte form about every 500 ms. Receivers MUST accept any
length >= 24 and ignore unknown tail bytes. The offset table and version note
are in [`docs/design/opv1-wire.md`](../design/opv1-wire.md) §3.10, and the
generated vector corpus contains both the 24-byte and 80-byte forms
(`timing`, `timing_with_stages`).

Why not a new packet type: `TYPE_TIMING` already carries the frame identity and
the host timestamps used by the viewer's transit calculation. Adding a type
would require a second round of capability negotiation and a second frame-ID
join for no extra information. Extending the payload keeps old clients working
because the first 24 bytes are byte-identical to the legacy packet.

Wire cost: one 96-byte TCP packet every 500 ms (header included), or about
0.15 kbit/s. That is negligible next to video and does not gate video.

## 6. Targets

Targets are for a 1080p60 LAN stream on a wired gigabit link, with hardware
encoding/decoding and the host and viewer on the same switch:

| Stage | Target | Rationale |
| --- | --- | --- |
| `capture_us` | <= 2 ms p95 | One GPU copy of a 1080p BGRA frame; anything higher means a stall in the duplication path. |
| `encode_us` | <= 4 ms p95 | NVENC low-latency preset at 1080p60; a P6/quality preset can be slower. |
| `send_us` | <= 1 ms p95 | Packetisation and a queue hand-off; the network write happens on another thread. |
| Network transit | <= 2 ms p95 | One switched LAN hop, including the viewer's socket wake-up. |
| `recv_us` + `reassemble_us` | <= 2 ms p95 | Socket read plus reorder for one frame; UDP adds FEC/de-jitter work. |
| `decode_us` | <= 3 ms p95 | Hardware decode of one 1080p access unit. |
| `present_us` | <= 1 frame (16.7 ms at 60 Hz) p95 | The frame must not miss its refresh deadline; the measurement is the draw call, not the wait for the next vsync. |

These are budgets, not hard pass/fail gates: a busy desktop, a Bluetooth link,
or a power-saving plan can blow any of them. The bench workflow is non-blocking
and reports numbers only.

### 6.1 Measured numbers

See §8 for the measured table. It was recorded under
`docs/verification/data/2026-10-28/`; a cell that was not measured is written
as **not measured**, never as a zero.

## 7. `present_us` implementation

The Tauri viewer decodes with WebCodecs and draws the decoded `VideoFrame` on a
2D canvas inside `requestAnimationFrame` (`UnifiedStreamPlayer.tsx`). `present_us`
is the time from entering the rAF callback to the end of `ctx.drawImage`
(including a canvas resize if the frame size changed). It measures submission
and CPU draw cost. It does **not** include the wait for the compositor to
present, because the browser does not expose that without
`requestVideoFrameCallback` on a video element or explicit WebGPU submit
timestamps.

`requestVideoFrameCallback` is not implemented: the player renders to a
`<canvas>`, not a `<video>` element, so the callback is unavailable. WebGPU is
also not implemented in this player; the HUD's `isWebGpu` value is a capability
label, not a render path. If WebGPU is added later, `present_us` should be the
CPU time to encode/submit the command buffer and the first fence wait, and this
section must be updated.

## 8. Measured results

Measurement date: 2026-10-28. Machine: the Windows development PC (NVIDIA RTX
5070, NVENC), Windows 11. Stream: `orchardpane-win-host.exe --fps 60 --bitrate
50000`, 1080p60, H.264, one viewer over **loopback** (`127.0.0.1`).

The loopback probe (see the runbook) connects over TCP, completes the OPV1
hello, and reads video and timing packets. It measures `recv_us` for each video
frame and computes the host stages from the timing packet's one-second window.
`reassemble_us`, `decode_us`, and `present_us` are not produced by the probe:
there is no FEC/reorder stage in the raw TCP probe and it does not decode or
draw. Those cells are marked **not measured** rather than guessed. A real
end-to-end run through the Tauri viewer is required for those stages and is
listed in the runbook.

| Stage | Target p95 | Measured p50 | Measured p95 | Samples | Notes |
| --- | --- | --- | --- | --- | --- |
| `capture_us` | <= 2 ms | 1.4 ms | 4.6 ms | 25 windows | **Over budget.** Median of the per-second windows; p95 ranged 1.4-7.7 ms. Source was 1440x1080 WGC, loopback, mostly static desktop. |
| `encode_us` | <= 4 ms | 0.10 ms | 0.14 ms | 25 windows | NVENC call + bitstream lock; p95 one outlier window of 1.8 ms. |
| `send_us` | <= 1 ms | 0.04 ms | 0.06 ms | 25 windows | Parameter-set prefix + queue hand-off. |
| Network transit | <= 2 ms | 0.21 ms | 0.37 ms | 49 timing packets | **Loopback lower bound**, derived from the ping/pong offset; p99 was 5.5 ms on a burst. |
| `recv_us` | <= 2 ms | 0.04 ms | 0.11 ms | 1405 frames | Loopback probe, payload read only. |
| `reassemble_us` | <= 2 ms | not measured | not measured | 0 | Needs the UDP/FEC receiver or the viewer. |
| `decode_us` | <= 3 ms | not measured | not measured | 0 | Needs WebCodecs in the viewer. |
| `present_us` | <= 16.7 ms | not measured | not measured | 0 | Needs the viewer's canvas path. |

`capture_us` is the only stage that misses its target on this machine, and the
miss is consistent across the run (median p95 4.6 ms over 25 windows). The host
received 448-503 duplication callbacks per second while encoding 57-60 fps, so
the copy path is being asked to work much harder than the stream rate. That is
recorded in `FINDINGS.md`; it is a host-side follow-up, not a measurement bug.

`encode_us` was measured around NVENC's `nvenc_encode_picture` plus the
bitstream lock on a mostly static desktop, which produces very small P frames;
treat 0.1 ms as a content-dependent number, not a worst case. A high-motion
scene (for example `latency-probe.html`) is the right way to stress it.

The measured table is filled from the run log in
`docs/verification/data/2026-10-28/` (`host-loopback.json` plus the per-second
lines in `host-loopback.log`). The probe was a one-off TCP OPV1 client; the
`reassemble_us`, `decode_us`, and `present_us` rows require the Tauri viewer and
are marked **not measured** rather than guessed. Loopback removes the switch and
the second machine, so network transit is a lower bound, not a LAN number.

