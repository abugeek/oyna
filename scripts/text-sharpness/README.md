# Text sharpness harness (07-M0)

This directory holds the two pieces of the "sharp within 0.5 s" measurement:
`workload.html` produces a scrolling-then-stopped screen with a trustworthy stop
time, and `ssim.py` turns the host frame and the viewer's presented frames into a
number.

The target, agreed in
[07-sharp-text-and-intra-refresh.md](../../docs/plans/phase-1/07-sharp-text-and-intra-refresh.md):
SSIM >= 0.98 on the text crop **within 500 ms of the stop**, and the value held
for at least three consecutive presented frames.

Nothing here is part of the product. It is a measurement rig: it is allowed to be
slow, to write files to disk and to need a person to press a button.

## 1. Run the workload

Open `workload.html` in the browser on the machine whose screen is captured (the
host). Opening the file directly works; serving it avoids any file-path surprise:

```powershell
python -m http.server 8000 --directory scripts/text-sharpness
# http://127.0.0.1:8000/workload.html
```

Before starting:

* Full-screen the browser and set zoom to 100 percent. The page reports a
  warning when `devicePixelRatio` is not 1, because the crop rectangle it
  publishes assumes one CSS pixel per frame pixel.
* Do not move or resize the window after the run; the crop is recorded per run.

Press **Start** (or `Enter`). The page scrolls the bordered 760x440 text region
linearly for `?duration=` milliseconds (default 8000), then stops dead and
stamps the stop instant in the top-left corner:

* `hh:mm:ss.SSS` wall clock at the stop,
* `perf <ms>` from `performance.now()`,
* `run <id> hex <id>` plus a QR-like block pattern derived from the run id, so a
  captured frame can be matched to the run by eye or by script,
* a `WARNING devicePixelRatio=` line when the ratio is not one.

`Esc` stops early; that is for automation and for aborting a run.

### What the page publishes

`window.__oyna` lives for the whole page lifetime:

```js
{
  start(),            // begin a run; ignored while scrolling
  stop(),             // stop now (automation); no-op unless scrolling
  state,              // "idle" | "scrolling" | "stopped"
  stopPerfMs,         // performance.now() at the stop, null before
  stopWallClockMs,    // Date.now() at the stop, null before
  crop: { x, y, w, h } // on-screen rect of the bordered region, CSS px
}
```

`crop` is refreshed on every scroll frame and on resize. It is the rectangle to
pass to `ssim.py --crop`.

On the stop the page also fires:

```js
document.addEventListener("oyna-stop", (event) => {
  // detail: { runId, stopPerfMs, stopWallClockMs, durationMs, crop }
});
```

and logs the same values to the console, which is the easiest way to copy them
into the run notes.

## 2. Capture the reference frame on the host

The reference is the host's own picture at the stop: what the viewer *should*
show. Both sides must be the same resolution and the same pixel grid, otherwise
the crop addresses different pixels on each side.

* **Swift host (current Mac host).** `--dump-frame-on-idle` (debug only) writes
  the last captured frame when the stream goes idle, which is exactly the stop.
  Name the file with the stop PTS so `ssim.py` can read it:
  `host-pts=12.345.png`. If the flag is not in the binary you are running, the
  debug capture has not landed in that build yet; use a screenshot of the host
  desktop at 100 percent scaling for that run and say so in the notes.
* **Rust Mac host.** The same flag once plan 09 M5 replaces the Swift host.
* **Windows host.** No frame-dump flag exists. Take a screenshot of the host
  desktop (the machine showing the workload, display scaling 100 percent) right
  after the stop and crop nothing: pass the same `--crop` to both sides.

## 3. Capture the presented frames on the viewer

The viewer side needs a *series* of frames with their presentation times, not a
single picture.

* **Tauri viewer.** The **Save frame** button writes a 256x256 centre crop of
  the rendered canvas to `/tmp/oyna-mac-frame.bmp` (`save_debug_frame` in
  `src-tauri/src/stream_client.rs`). It saves one frame per press and it is
  disabled while native video is active, so it is a spot check, not a series.
* **WinUI viewer.** The debug frame key writes the presented frame to disk with
  its presentation time in the file name. The harness does not depend on which
  key it is, only on the naming contract below.

### File-name contract

Every presented frame must carry its presentation time in the name:

| Convention | Example | Unit |
|---|---|---|
| `pts=<seconds>` | `frame-pts=12.345.png` | seconds |
| `pts=<n>ms` | `frame-pts=12345ms.png` | milliseconds |
| `<n>ms` | `frame-00012345ms.png` | milliseconds |

PNG, JPEG and BMP all read. If no frame in the directory carries a PTS, the
script falls back to modification-time order and says so; mixing named and
unnamed frames is refused with a warning.

### If a side saves a centre crop

`save_debug_frame` keeps the middle 256x256 pixels of the canvas. The same crop
rectangle then addresses different content on the two sides. Either capture full
frames for the run, or translate the rectangle for the cropped side:

```
x_cropped = x_region - (frame_width  - cropped_width)  / 2
y_cropped = y_region - (frame_height - cropped_height) / 2
```

and pass a separate rectangle to the script (run it once per side and compare
the two scores, or pre-crop the reference to match).

## 4. Compute SSIM

```powershell
python scripts/text-sharpness/ssim.py `
  --source docs/verification/data/phase-1/baseline/host-pts=12.345.png `
  --presented docs/verification/data/phase-1/baseline/viewer-frames `
  --crop 320,160,760,440 `
  --stop-pts 12.345 `
  --run 0007 `
  --out docs/verification/data/phase-1/baseline/sharpness-1080p60-h264.csv
```

`--stop-pts` is the presentation clock's stop time. Take it from the `oyna-stop`
event, or let the script read it from `pts=` in the source file name when the
host dump is named that way. Without either, the script warns and uses the first
presented frame, which is not a real measurement.

Output columns:

| Column | Meaning |
|---|---|
| `run` | `--run`, default the source file stem |
| `frame` | presented frame file name |
| `pts_s` | presentation time in seconds |
| `ssim` | mean SSIM on the crop, luma only, 11x11 gaussian, C1 = 0.01^2, C2 = 0.03^2 |
| `time_to_sharp_ms` | `pts_s` minus the stop, in ms; empty before the stop |
| `sharp_held` | `true` when this frame and the next two are all >= 0.98 |

The printed summary is the line to copy into the notes:
`first_sharp_pts_s`, `time_to_sharp_ms`, `sharp_held`. Exit code is 1 when no
frame after the stop reached the threshold.

Read the first sharp frame, not the best one: a single late 1.0 after a long soft
period still means the user stared at mush. `sharp_held=false` with a small
`time_to_sharp_ms` means the sharp frames did not stay sharp — usually a
refinement frame followed by another coarse frame, which is a real defect.

Threshold and hold length can be changed with `--threshold` and `--hold`, but the
0.98 / 3 defaults are the agreed definition; do not change them in a report.

## 5. Freezes and drop recovery

Freeze counting uses the same presented-frame series and
[`scripts/present-gap.py`](../present-gap.py):

```powershell
python scripts/present-gap.py viewer-frames.csv --freeze-ms 200 `
  --drop-window 12.0,13.0 --out docs/verification/data/phase-1/baseline/present-gap.csv
```

The CSV needs a `pts_s` or `present_ms` column. A gap over `--freeze-ms` between
two distinct frames is a freeze; a gap overlapping `--drop-window` was injected
on purpose and is reported as `drop_gap_ms` with `recovery_ms` (first frame after
the drop window, relative to its end) instead of being counted as a freeze.

## 6. Self-tests

Both scripts check themselves on synthetic inputs; this is the gate the harness
commit has to pass on any machine:

```powershell
python scripts/text-sharpness/ssim.py --selftest
python scripts/present-gap.py --selftest
```

`ssim.py --selftest` builds identical, JPEG, blurred, shifted and noisy copies of
a text-like fixture and asserts the ordering (`identical` ~1.0, JPEG > 0.98,
the three degraded copies < 0.98), then runs the full analysis on a synthetic
frame directory. `present-gap.py --selftest` generates a steady 60 fps series, a
250 ms freeze and a one-second drop, and asserts the analyser finds exactly those
events.

## 7. Where results go

Baseline and feature runs are written to
[`docs/verification/data/phase-1/baseline/`](../../docs/verification/data/phase-1/baseline/README.md).
Record the numbers for the current Tauri viewer and the Swift/Windows hosts
before any 07 change lands; a "before" number reconstructed after the change is
not a baseline.
