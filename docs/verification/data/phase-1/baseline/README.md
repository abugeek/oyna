# Phase 1 baseline measurements (07: sharp text and intra refresh)

This directory holds the **before** numbers for plan 07. Nothing in plan 07 may
land until the rows here exist for the hosts and viewers that ship today:

| Row | Host | Viewer | Why it is here |
|---|---|---|---|
| 1 | Swift Mac host (`macos-host`) | Tauri viewer | the daily-use pair the interim app ships |
| 2 | Swift Mac host (`macos-host`) | WinUI viewer | the viewer that gets LTR acks in 07-M3 |
| 3 | Windows host (`crates/windows-host`) | Tauri viewer | the NVENC path that gets intra refresh in 07-M4 |
| 4 | Windows host (`crates/windows-host`) | WinUI viewer | same, on the viewer that will send LTR acks |

A number measured after a 07 change is not a baseline. If a row is missing when
the change is ready, delay the change and take the row, or write down in
`notes.md` that the row does not exist and why the comparison is not possible.

## Files and names

```
docs/verification/data/phase-1/baseline/
  README.md                                  this file
  notes.md                                   conditions, commits, what failed
  sharpness-<stream>-<host>.csv              ssim.py output
  present-gap-<stream>-<host>.csv            present-gap.py output
  idle-<audio>-<stream>-<host>.csv           idle-traffic.ps1 output
  host-pts=<seconds>.png                     reference frame for one run
  viewer-frames-<run>/                       presented frames for one run
```

`<stream>` is the settings string used everywhere else in the repo, for example
`1440p60-h264` or `1440p60-hevc`; `<host>` is `mac-swift`, `mac-rust` or
`win-nvenc`; `<audio>` is `audio-on` or `audio-off`.

Presented-frame directories can be large. Keep the CSV and the reference frame in
git, keep the frame series out of it and record the directory name plus a
SHA-256 of the archive in `notes.md`, the same rule the latency runbook uses for
raw video.

## What each script writes

### `scripts/text-sharpness/ssim.py` - text sharpness

Header:

```
run,frame,pts_s,ssim,time_to_sharp_ms,sharp_held
```

* `run` - the workload run id (`--run`); matches the pattern stamped in the
  corner of the captured frame.
* `frame` - presented frame file name, which carries its presentation time.
* `pts_s` - presentation time of that frame, seconds.
* `ssim` - mean SSIM between the host reference crop and this frame's crop,
  luma only, 11x11 gaussian window, C1 = 0.01^2, C2 = 0.03^2, range 255.
* `time_to_sharp_ms` - time from the stop to this frame, milliseconds; empty for
  frames before the stop.
* `sharp_held` - `true` when this frame and the next two consecutive presented
  frames are all >= 0.98.

The reportable number is the first frame after the stop with `ssim >= 0.98`:
its `time_to_sharp_ms` and whether `sharp_held` is `true`. Target: <= 500 ms with
the hold satisfied.

### `scripts/present-gap.py` - freezes and drop recovery

Header:

```
frames,distinct_frames,freezes,worst_gap_ms,longest_freeze_ms,drop_start_s,drop_end_s,drop_gap_ms,recovery_ms
```

* `frames` - rows in the input, `distinct_frames` - after collapsing repeated
  timestamps.
* `freezes` - gaps over `--freeze-ms` (default 200) that are not the injected
  drop; `worst_gap_ms` - the largest gap of any kind; `longest_freeze_ms` - the
  largest counted freeze, `0` when there was none.
* `drop_start_s`, `drop_end_s` - the `--drop-window` used; empty when none was
  given.
* `drop_gap_ms` - the gap that overlaps the drop window; `recovery_ms` - first
  presented frame after the drop window minus its end.

Targets: no freeze over 200 ms at 3 percent random loss, `recovery_ms` <= 300
after a one-second drop.

### `scripts/idle-traffic.ps1` - idle bitrate

Header:

```
utc_start,utc_end,motion_seconds,seconds,settle_seconds,window_s,tcp_port,udp_ports,audio,source,packets,duplicate_snapshots,bytes_total,bytes_tcp,bytes_udp,bytes_other,motion_bytes,idle_kbps
```

* `window_s` - length of the reported window (`-Seconds` minus `-SettleSeconds`,
  default 50 s); the motion phase and the settling seconds are excluded.
* `source` - `pktmon` when the number is the session's own bytes, or
  `adapter-counters` when pktmon was unavailable and the number is an upper bound
  for the whole adapter. A row with `adapter-counters` is not comparable with a
  `pktmon` row; say which one it is whenever the number is quoted.
* `duplicate_snapshots` - packets reported twice by two component edges and
  counted once. A large number means `-Component` should be narrowed to one
  component id.
* `bytes_total` / `bytes_tcp` / `bytes_udp` / `bytes_other` - wire bytes in the
  window; `motion_bytes` is the motion phase, for context only.
* `idle_kbps` - `bytes_total * 8 / 1000 / window_s`.

Target: < 100 kbps with audio on. Record audio on and audio off as separate rows,
because Opus at 192 kbps dominates the idle figure when it is running.

## Recorded baselines

Fill this table in as the rows are measured. Keep the detailed conditions in
`notes.md`; the table exists so a reader can see at a glance which comparisons are
available.

| Date | Commit | Row | Stream | time to sharp (ms) | held 3 | freezes > 200 ms | recovery after 1 s drop (ms) | idle kbps (audio on) | idle kbps (audio off) | CSV prefix |
|---|---|---|---|---|---|---|---|---|---|---|
| | | | | | | | | | | |

## Conditions to record in `notes.md`

Every condition listed in
[`docs/verification/latency-runbook.md`](../../../latency-runbook.md) section 1
applies here as well. Additionally record:

* which side ran the workload page, and the browser, version and zoom;
* the crop rectangle used, and the workload run ids;
* the frame source on each side (host dump flag or screenshot, viewer recorder)
  and the frame-name convention if it is not the documented one;
* whether the viewer window was full-screen at 100 percent scaling, and both
  display resolutions;
* for idle traffic: `-Audio`, whether audio was actually streaming (Opus packets
  present in the capture), and the pktmon `-Component` used.

Never write a missing measurement as `0`. Write "not measured" and say why, so
the next person does not compare a fake zero with a real number.
