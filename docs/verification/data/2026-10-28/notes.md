# WS-13a loopback latency run, 2026-10-28

## Environment

* Commit: `d119d70eb0a4ad9439cd9317a32cdc7e1c8af811` plus the uncommitted
  WS-13a working tree (release binary built from it).
* OS: Windows 11 Pro 10.0.26300.
* CPU: AMD Ryzen 7 9800X3D.
* GPU: NVIDIA GeForce RTX 5070, driver 32.0.16.2101.
* Encoder: NVENC H.264, default latency preset (no `--encode-quality`).
* Stream: `orchardpane-win-host.exe --port 5901 --fps 60 --bitrate 50000
  --latency-sample 1`.
* Source: 1440x1080 desktop, one local viewer over TCP loopback
  (`127.0.0.1:5901`).
* Host processed 448-503 duplication callbacks per second and encoded
  57-60 fps.

## Conditions

* Loopback only: no switch, no second machine, no Wi-Fi or Bluetooth involved.
* Desktop mostly static during the run (normal development desktop).
* Power plan: not changed for the run.
* No other screen capture or encoder consumer was running.
* The probe is a one-off Python TCP client (`ws13a_probe.py`, not committed);
  it sends a plain OPV1 hello with no UDP flag, reads video and timing packets,
  sends a ping every 200 ms, and computes the host/viewer offset from the
  lowest-RTT pong.
* Camera tools were not used: this run does not include glass-to-glass or A/V
  skew numbers.

## Results

From `host-loopback.json` (last one-second window) and the 25 per-second
`orchardpane::latency` lines in `host-loopback.log`:

| Stage | p50 | p95 | p99 | Samples | Source |
| --- | --- | --- | --- | --- | --- |
| capture_us | 1.4 ms (median of windows) | 4.6 ms (median; range 1.4-7.7) | 8.2 ms max | 25 windows | host, loopback |
| encode_us | 0.10 ms | 0.14 ms (one 1.8 ms window) | 1.8 ms max | 25 windows | host, loopback |
| send_us | 0.04 ms | 0.06 ms | 0.18 ms max | 25 windows | host, loopback |
| recv_us | 0.04 ms | 0.11 ms | 0.15 ms | 1405 frames | probe, loopback |
| transit_us | 0.21 ms | 0.37 ms | 5.5 ms | 49 timing packets | probe, ping/pong offset, loopback |
| reassemble_us | not measured | not measured | not measured | 0 | needs viewer/UDP |
| decode_us | not measured | not measured | not measured | 0 | needs viewer |
| present_us | not measured | not measured | not measured | 0 | needs viewer |

Best loopback RTT from ping/pong: 55 us.

## Observations

* `capture_us` misses the 2 ms p95 target consistently. The duplication
  callback rate (448-503/s) is far above the 60 fps encode target, so the copy
  path is busy. Recorded in `FINDINGS.md`.
* `encode_us` is content-dependent: a static desktop produces small P frames.
  Do not use this run as the high-motion encode number.
* `transit_us` p99 includes at least one burst; the median and p95 are the
  useful loopback figures.
* Everything except `reassemble_us`, `decode_us`, and `present_us` was measured
  on this machine. The three missing stages require the Tauri viewer (or the
  UDP/FEC path) and are explicitly not zero.

## Files

* `host-loopback.log` - host log with one `orchardpane::latency` window per
  second (ANSI escapes included).
* `host-loopback.json` - probe summary (last window plus receive/transit
  percentiles).
