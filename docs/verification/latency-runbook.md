# Latency verification runbook

This runbook covers the three measurement tools that ship with the repo:

1. `scripts/measure-latency.py` - glass-to-glass and A/V skew from an external
   camera recording.
2. `scripts/latency-flash.ps1` - full-screen flash (and optional click) on the
   host desktop, used together with the analyzer.
3. `scripts/latency-probe.html` - a high-motion, wall-clock barcode workload for
   reading a frame's timestamp from a photograph or a slow-motion clip.

It also covers the in-product per-stage numbers (`capture_us` ... `present_us`)
described in [`docs/design/latency-budget.md`](../design/latency-budget.md).
The camera tools answer "how long does the whole path feel"; the per-stage HUD
answers "which stage regressed".

Store every result under `docs/verification/data/<YYYY-MM-DD>/`. Use the run
date, not the commit date. One directory can hold several runs; name the files
after the stream settings, for example:

```
docs/verification/data/2026-10-28/
  camera-1080p60-240fps.mp4          # optional raw clip (large; keep out of git)
  camera-1080p60.json                # measure-latency.py --json output
  host-1080p60-50000.log             # host stdout/stderr with RUST_LOG
  stages-1080p60.txt                 # HUD / timing-window numbers
  notes.md                           # machine, link, conditions, what failed
```

Raw video is usually too large for git. Record its filename and SHA-256 in
`notes.md` and keep the JSON, logs, and notes in the repository.

## 1. Conditions to record

Record these in `notes.md` before measuring; a number without them is not
reproducible.

* Machine: CPU, GPU, driver version, Windows build.
* Encoder: NVENC or WMF, preset (`--encode-quality` or not), codec.
* Stream: `--fps`, `--bitrate`, resolution, TCP or UDP.
* Network: loopback, same switch, Wi-Fi band and AP, or VPN. Bluetooth off?
* Display: host and viewer refresh rates, HDR on/off, resolution scaling.
* Power: Windows power plan (Balanced/High performance) and whether the laptop
  is on battery.
* Background load: browsers, OBS, other viewers, Windows Update.
* Camera: resolution, capture FPS, manual exposure/focus, distance.
* Date/time and the commit hash (`git rev-parse HEAD`).

Best-effort baseline for a LAN comparison:

* Wired gigabit on both ends, no VPN.
* Bluetooth off; Wi-Fi off if the link is wired (otherwise record the band,
  2.4 vs 5/6 GHz, and the AP model).
* High performance power plan; host and viewer plugged in.
* Host display and viewer display both at 60 Hz, HDR off.
* No other screen capture or hardware encoder consumer running.
* Close the HUD (`Ctrl+Shift+H` or the player toggle) for camera tests; the HUD
  overlay can be recorded but it changes what the camera sees.

## 2. Per-stage measurement in the product

The host logs one line per second and the viewer HUD shows the same window.

### 2.1 Host

```powershell
$env:RUST_LOG = "orchardpane=info"
.\target\release\orchardpane-win-host.exe --fps 60 --bitrate 50000 --latency-sample 60
```

`--latency-sample 60` traces one frame in 60 at `DEBUG`; the per-second window is
always logged at `INFO` and is not affected by the sampling interval. `0` is
treated as `1`.

Expected line, once per second:

```
INFO orchardpane::latency: host latency window capture_p50_us=... capture_p95_us=... capture_p99_us=... encode_p50_us=... send_p50_us=... samples=...
```

### 2.2 Viewer

Open the stream, open the HUD, and look at **STAGE LATENCY (1s)**. The table
shows `p50`, `p95`, `p99`, and a source badge:

* `host est.` - measured on the host, shown as an estimate because the clock
  domain crosses the network.
* `viewer` - measured locally.
* `n/a` - no sample in the last window; the stage was not measured. This is not
  the same as zero latency.

The viewer calls `get_orchard_stream_metrics` once per second while the HUD is
visible; each call rotates the local window. Keep the HUD open for at least 30
seconds before copying numbers so the first partial window is not mistaken for a
steady state.

`present_us` is measured on the Canvas2D rAF path (see the design doc §7).
WebGPU and `requestVideoFrameCallback` are not implemented in this player, so
their variants are never reported.

### 2.3 Loopback probe (no second machine)

Use this to verify the host pipeline and the 80-byte timing packet without a
switch or a viewer. It connects to `127.0.0.1:5901`, sends an OPV1 hello, and
reads video/timing packets for a fixed duration. It reports:

* the host window from the last 80-byte timing packet (capture/encode/send
  p50/p95/p99);
* `recv_us` p50/p95 measured around each video payload read;
* `reassemble_us`, `decode_us`, and `present_us` as **not measured** - the raw
  TCP probe has no reorder/FEC stage and does not decode or draw.

Start the host as above, then run the probe once per run and redirect its output
into the run directory. The probe is deliberately not part of the product; keep
the exact script revision in `notes.md` if it is a one-off.

Loopback results are a lower bound for network transit. Label them "loopback"
in every report; never present them as a LAN number.

## 3. Camera measurement (glass-to-glass)

This measures host display -> camera -> viewer display, including scanout and
camera exposure. It is the number a user feels, and it is independent of the
host clock.

### 3.1 Prepare

1. Put the host display and the viewer display in the same camera frame.
2. Lock the camera to manual exposure and focus. Auto-exposure turns a black
   frame into a slow grey ramp and breaks edge detection.
3. Record at 120 or 240 fps if the camera supports it. At 240 fps one frame is
   4.17 ms of quantization; at 60 fps it is 16.7 ms.
4. Set the player to the mode under test (Desk or Game) and leave it running
   for a few seconds before recording.

### 3.2 Run the flash on the host

```powershell
.\scripts\latency-flash.ps1 -IntervalMs 500 -Beep -LogPath .\docs\verification\data\2026-10-28\flash.csv
```

* `-IntervalMs` is the white/black period. 500 ms gives about two flashes per
  second; use 1000 ms if the camera buffer struggles.
* `-Beep` plays a 1 kHz click on the host audio output. It is an onset marker
  for A/V skew, not the measurement itself.
* The window is full-screen; `Esc` closes it.
* Keep the host audio output audible to the camera (or route it to the viewer)
  if you want an A/V skew number.

### 3.3 Analyze

```powershell
python scripts/measure-latency.py .\docs\verification\data\2026-10-28\camera-1080p60-240fps.mp4 `
  --fps 240 `
  --host-roi 0,0,960,540 `
  --client-roi 960,0,960,540 `
  --json .\docs\verification\data\2026-10-28\camera-1080p60.json
```

* `--host-roi x,y,width,height` and `--client-roi ...` select the two screen
  regions. The defaults split the frame in half; always pass explicit ROIs for a
  real run.
* `--max-latency-ms` (default 2000) bounds the host-to-client matching window.
* `--min-contrast` (default 25) and `--refractory-ms` (default 80) tune edge
  detection. Lower `--min-contrast` if no flashes are found; raise it if the
  camera noise triggers false edges.
* `--json` writes the same object that is printed, which is what belongs in the
  run directory.

Read `glass_to_glass.samples` first. If it is zero, the script prints a warning:
check ROIs, polarity (the flash must be bright on a dark desktop), and contrast.
Report the p50 and p95 plus the camera frame interval; do not report a single
lucky sample.

`av_skew` is audio onset minus client flash onset; positive means audio is late.

## 4. Barcode probe (cross-platform timestamp reading)

`scripts/latency-probe.html` draws a 60 fps high-motion canvas with a 4-row
barcode that encodes `Date.now()` in 32 bits. The Android `LatencyProbe` and
any camera-based workflow can decode the barcode from a photographed or filmed
frame and compare it with the host clock.

Serve it over HTTP (opening `file://` works in most browsers, but a local server
avoids autoplay restrictions):

```powershell
python -m http.server 8000 --directory scripts
# open http://127.0.0.1:8000/latency-probe.html?block=64
```

* `block` is the barcode block size in pixels (default 64); increase it when the
  camera is far away, decrease it to keep all 19 columns on screen.
* Magenta sentinels mark the first and last column; rows 1 and 3 are the
  complements of rows 0 and 2, so a smeared frame can be rejected.
* The workload is deliberately high-motion so the encoder cannot cheat with a
  static scene.

Photograph the viewer showing the probe, decode the barcode, and compare with
`Date.now()` on the host at the moment of capture. This is a manual check; it is
useful for validating the camera pipeline and the NTP offset, not a replacement
for §3.

## 5. Reporting

For every run, write `notes.md` with:

* commit hash, host and viewer builds, stream settings, network and power
  conditions;
* the per-stage p50/p95 (and p99 when the window had enough samples), with
  `loopback` or `LAN` and `host est.`/`viewer` labels;
* the camera `glass_to_glass` p50/p95 and sample count, plus camera FPS;
* anything that was not measured, and why;
* defects found, with a `FINDINGS.md` entry if the defect is in the repository.

Never write a missing measurement as `0 ms`. Use "not measured" so the next
person does not compare a fake zero with a real number.
