# Objective latency, A/V sync, fuzzing, and device smoke tests

This is the P2 verification procedure. Software timestamps are useful for
regressions, but they are not glass-to-glass numbers. The acceptance test below
uses one external camera to observe the host and client panels at the same
time, plus the client speaker for A/V skew.

## Hardware setup

1. Put the host display and the client display side by side in one camera
   frame. Both must be fully visible and have the same flash polarity.
2. Use a phone or camera at 120 or 240 fps, preferably with manual exposure and
   manual white balance. Lock focus.
3. Place the microphone near the client speaker. If the host also plays the
   click, mute the host output or cover its speaker; otherwise the analyzer can
   see two click sources.
4. Keep the network and encoder settings unchanged between the software HUD
   reading and the camera run.

## Record

On the Windows host:

```powershell
.\scripts\latency-flash.ps1 -IntervalMs 500 -Beep -LogPath "$env:TEMP\oyna-flash.csv"
```

Connect the viewer over the transport under test and start recording before the
first flash. Stop after at least 30 host/client flash pairs.

## Analyze

```powershell
python -m pip install numpy opencv-python
python scripts\measure-latency.py capture.mp4 --fps 240 `
  --host-roi 0,0,960,540 --client-roi 960,0,960,540 `
  --json "$env:TEMP\oyna-latency.json"
```

`--host-roi` and `--client-roi` are `x,y,width,height` in camera pixels. If they
are omitted the left and right halves of the frame are used. The command prints
JSON with:

- `glass_to_glass.p50_ms`, `p95_ms`, `max_ms` - client flash onset minus host
  flash onset on the same camera clock; this includes display scanout and one
  camera frame of quantization.
- `av_skew.p50_ms`, `p95_ms` - audio click onset minus client flash onset.
  Positive means audio is late relative to video. Use the absolute value for
  the sync budget.

The host CSV is only for correlating a run with logs. The camera clock, not the
CSV, is the measurement source.

## Acceptance targets

These are engineering targets, not claims about every link:

| Metric | Clean wired/5 GHz LAN | Weak 2.4 GHz link |
| --- | --- | --- |
| Glass-to-glass p95 | <= 50 ms | <= 100 ms, record the exact value |
| Glass-to-glass max | <= 80 ms | <= 160 ms, record link details |
| Absolute A/V skew p95 | <= 20 ms | <= 40 ms |
| HUD p95 pipe vs camera p95 | within one camera frame + 15 ms | same |

Attach the JSON to the release notes and compare it with the on-screen p95 HUD.
A camera run is invalid if fewer than 30 matches were detected or if either ROI
saturates the sensor (clipped white/black).

## Software HUD

While streaming, the viewer's **P95 HUD** shows:

- `pipe` = p95 host capture age at receipt + p95 client receive-to-draw. It
  excludes compositor and panel scanout, so it should be lower than the camera
  measurement.
- `loss` = aggregate receiver loss since session start; `p95` is the p95 of
  per-report loss, which exposes bursts hidden by an aggregate.
- p95 RTT, transit, and encode samples.

The Rust side keeps the last 256 latency samples and 64 receiver reports. This
is long enough for a stable p95 without hiding a change that happened minutes
ago.

## WGC restart smoke

Run this on Windows with the host binary built. It launches the host with
`OYNA_WGC_CAPTURE=1`, performs two separate handshakes, and requires an ACK
plus a video packet from each session and two worker starts in the parent log:

```powershell
.\scripts\smoke-wgc-restart.ps1
```

On a static desktop WGC may emit only the initial frame per session; one video
packet is enough to prove the worker initialized and the pipe delivered it.
Move a window if you want to confirm sustained capture.

## Fuzzing

```bash
cargo install cargo-fuzz --locked
cargo +nightly fuzz run packet
cargo +nightly fuzz run crypto
cargo +nightly fuzz run receiver
```

Run each target for at least 10 minutes in CI or an hour before a release. The
targets must not open sockets or construct a sender. Preserve every reproducer
in `fuzz/corpus/<target>/` after fixing it.

## Real-device smoke

Android (host already running; phone connected over adb):

```powershell
.\scripts\smoke-real-device.ps1 -HostAddress 192.168.1.5 `
  -AndroidSerial TFY-LX1 -DurationSeconds 20
```

The script checks TCP reachability, installs the APK when supplied, clears
logcat, launches the activity with UDP requested, then requires evidence of the
hello ACK, UDP receiver startup, codec configuration, and decoded frames. It
writes `logcat.txt` and `summary.txt` under `.tmp/smoke-android-<timestamp>/`.

iPhone (macOS host):

```bash
DEVICE_ID=... HOST=192.168.1.4 PORT=5901 \
  bash scripts/smoke-ios-real-device.sh
```

This builds and installs through `docs/ios-client/run-device.sh`, then copies the
app's `Documents/stream-metrics.json` back and fails when no frames decoded or
no transport was negotiated.

Both smoke scripts prove connectivity and decode, not latency. Always finish a
release candidate with the camera procedure above.
