# WS-13 — End-to-End Latency Observability & Benchmarks

**Branch:** `quality/ws13-latency` · **Wave:** 2 · **Needs merged:** WS-04, 05, 06 (09 and
10 for the client-side spans)

## Goal

Every frame can be traced from capture to present, with a time for each stage, so
performance work is driven by measurements. Benchmarks guard the hot paths against
regressions.

## Steps

### 1. A frame ID that travels with the frame
Check what the stream already carries: the OPV1 `TYPE_TIMING` (11) packet and
`pts_us` / `capture_host_us` exist. Define one `frame_id` (or reuse `pts_us`) that is
stamped at capture and carried through encode → packetize → network → reassemble →
decode → present. Document the flow in `docs/design/latency-budget.md`.

### 2. Stage timestamps
- Rust (host and Tauri): a `tracing` span per frame with fields for each stage
  (`capture_us`, `encode_us`, `send_us`, `recv_us`, `reassemble_us`, `decode_us`), with
  sampling (for example 1 in 60), so tracing doesn't cost latency. Aggregate p50/p95/p99
  per second into the existing telemetry stream that the overlay shows.
- Swift and Kotlin hosts and clients: the same stage names, reported through the same
  telemetry packet.
- UI: `present_us` comes from `requestVideoFrameCallback` / the WebGPU submit time,
  shown in `TelemetryOverlay`.
- Clocks: stages on different machines need the host/viewer clock offset. The RTT
  ping/pong (`msg_type 252`) exists, so estimate the offset from it (NTP-style), and say
  so in the overlay.

### 3. Budget and regression benchmarks
- `docs/design/latency-budget.md`: a target per stage, for example LAN 1080p60: capture
  ≤ 2 ms, encode ≤ 4 ms, network ≤ 2 ms, decode ≤ 3 ms, present ≤ 1 frame. Fill in the
  measured values next to the targets.
- CI: run the WS-04 criterion benches on a schedule (not every PR, because shared
  runners are noisy), and store the results as artifacts. Optionally use a
  benchmark-comparison action, with a generous threshold (±15 %).
- Swift: an `XCTest` `measure` block for the Annex-B / AV1 / OPV1 parsers. Kotlin:
  `kotlinx-benchmark` or `androidx.benchmark` for the framing helpers. Add these only if
  the profiles show those paths matter.

### 4. A measurement runbook
`docs/verification/latency-runbook.md`: how to run `scripts/measure-latency.py`,
`latency-flash.ps1` and `latency-probe.html` for glass-to-glass numbers, what
conditions to control (Bluetooth off, Wi-Fi band, power plan), and where to put
results (`docs/verification/data/<date>/`).

## Done when

- The overlay shows live per-stage p50/p95.
- A latency budget doc exists with measured values, before and after Wave 1.
- Scheduled benches run in CI.
