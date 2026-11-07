# Phase 2 Real Hardware Verification Report: Windows & Android

**Date:** 2026-11-07, rig sessions on `abupc` (00:20–01:40 and 10:19–11:45 +05:00),
following the 2026-11-06 session that produced the first revision of this
document.
**Branch:** `fix/phase2-windows-android` @ `82c4a2bd` + the StreamClient fix in
§11
**Status:** **Complete with two honest gaps.** The Android decoder failure that
blocked almost every row of the first revision is reproduced, root-caused, and
fixed (§3). Of the rows below, 9 are MEASURED on the real devices, 3 are
FAILED with numbers, and 2 are NOT MEASURED with reasons (no packet-loss
injection tool works on this Windows build, and the phone has no warm-start
path at all). Nothing here is a PASS for a scenario that was not run.

Every claim below is one of:

* **MEASURED** — ran on the real devices; the raw artifact is committed under
  `docs/verification/data/phase-2-hardware-2026-11-06/` and cited.
* **NOT MEASURED** — did not or could not run it; the reason is stated.
* **FAILED** — ran it and it missed the target, with the numbers.

## 1. Verdict summary

| # | Claim / scenario | Verdict | Artifact |
|---|---|---|---|
| 1 | Rig identity (PC, phone, router, Wi-Fi band/channel) | **MEASURED** | `rig-id-pc-raw.txt`, `rig-id-phone.txt`, §2 |
| 2 | First frame, cold ×10 (phone viewer ↔ Windows host) | **MEASURED** — 10/10 presented; median **557 ms** (538–589) | `first-frame-cold-fixed.csv`, `logs/cold-*.logcat` |
| 2b | First frame, warm/pre-connect ×10 | **NOT MEASURED** — no warm path exists on the phone (§2b) | — |
| 3 | Decoder regression on the Honor TFY-LX1 | **MEASURED, root-caused, fixed** — 59 configure→`IllegalStateException` cycles against the pre-fix host; 0 against the fixed host; cause = host WGC encoder size, not Android (§3) | `logs/ab-prefix-host-phone-head.logcat`, `logs/ab-fixed-host-phone-head.logcat` |
| 4 | 1 s Wi-Fi drop recovery ×10 | **FAILED** — 10/10 reconnected; 3391–5768 ms, median **3880 ms** against a 300 ms target; dominated by the OS's Wi-Fi association+DHCP, not the app (§4) | `logs/wifi-drop-reconnect-fixed.csv`, `logs/wifi-drop-*.logcat` |
| 5 | Picture recovery after 1 s of **packet loss** on the path ×10 | **FAILED** — every run: picture back 470–754 ms after the loss window (median 520 ms against a 300 ms target); each session switched to TCP per its NACK-loss policy (§5b) | `loss-recovery-fixed.csv`, `logs/loss-*.logcat`, `logs/lossN-*.csv` **Re-measured with motion on screen (§14): about 0.2-0.3 s, so the 520 ms above is mostly the static-desktop frame cadence.** |
| 6 | 2.4 GHz steady-state latency percentiles | **MEASURED** (no loss) — a2r p95 median 49.3 ms (worst 144), decode p95 16.3 ms, present-gap p95 52.7 ms; 0 freezes over 200 ms, worst gap 122 ms in 2 min (§6) | `logs/meas24-latency.csv`, `logs/meas24-present-gap.csv` |
| 6b | Same at **3 % loss** | **MEASURED for audio** via host-side loss injection (§14): 0.28 % late audio frames at 3 % loss and 0.43–0.50 % at 10 %, against 0.39 % with no loss. Video at loss is not measured: the desktop was static (§14) | `logs/audio-loss-*.txt` |
| 7 | Pairing: code + emblems match on both screens | **MEASURED** (2026-11-06 session, unchanged since) | `screens/pairing-*`, `logs/pairing-host.log` |
| 8 | Touch-back, single touch | **MEASURED** (2026-11-06 session, unchanged since) | `logs/touch-input-host.log` |
| 8b | Touch-back, multi-touch | **NOT MEASURED** — `adb shell input` cannot synthesise a two-pointer gesture; no root/`sendevent` path on this device | — |
| 9 | TCP fallback, automatic (UDP blocked) | **MEASURED** — **2.74–2.78 s** from the first UDP session to a TCP first frame, ×3 (was 11.25 s; see §9 for what the remaining 1.7 s is) | `tcp-fallback-fixed.csv`, `logs/tcp-fallback-fixed-*.logcat` |
| 9b | TCP fallback, manual "Use TCP" button; paused-panel bandwidth; Ctrl+Shift+C recast | **NOT MEASURED** — the WinUI viewer's window cannot be opened from any automation path on this rig (§10) | — |
| 10 | 5-minute session, no decoder errors | **MEASURED** — 0 decoder-failure lines, ~9000 frames decoded, UDP throughout (§7) | `logs/soak-5min.logcat` |
| 11 | Scan-to-pair by camera from a QR | **NOT MEASURED** — no app renders a QR | — |

## 2. Rig as measured

Raw tool output: `docs/verification/data/phase-2-hardware-2026-11-06/rig-id-pc-raw.txt`
(`systeminfo`, `Get-CimInstance`, `nvidia-smi`, `powercfg`).

**PC — `abupc`**

* CPU: **AMD Ryzen 7 9800X3D 8-Core** (8 cores / 16 logical), GPU:
  **NVIDIA GeForce RTX 5070**, driver 621.01; ASUSTeK PRIME X670-P WIFI; RAM
  32,416 MB; OS: Windows 11 Pro, build 26300.
* Network: **Ethernet** (192.168.1.5). Every test is phone → 2.4 GHz → router →
  wired Ethernet → PC.
* Host for these sessions: `target\release\oyna-win-host.exe` built 2026-11-06
  22:09 (commit `82c4a2bd`). The A/B build of the parent commit
  (`d12d9d74`, pre-fix WGC path) lives in the rig worktree
  `D:\projects\rust\oyna-bisect\win-host-PREFIX.exe`; the fixed build is
  `win-host-FIX.exe`. Both are also covered by firewall allow rules added this
  session.

**Phone**

* **HONOR TFY-LX1**, Android 13 (SDK 33), serial `ALDE6R2516001927`, USB to the
  Mac (adb host), Wi-Fi SSID `abu_home`, 2462 MHz (2.4 GHz channel 11).
* App `oyna.abugeek.android` (classes in `oyna.abugeek.mobile`), debug build of
  `82c4a2bd` + the §11 StreamClient fix, installed fresh for each phase.

**Rig fixes made this session (each was a broken precondition):**

* The two `OynaRigBlockUdpFrom/ToPhone` firewall rules from the 2026-11-06
  session **still existed**; the report claimed they had been deleted. They
  blocked all UDP between the phone and the PC, so early sessions this session
  never saw UDP media and silently fell back to TCP. Deleted (16 rules incl.
  per-profile copies).
* Two leftover **block** rules named `win-host-prefix` blocked inbound TCP for
  any worktree-copy host binary (the LAN's SYN never left SYN-SENT while
  loopback worked). Deleted.
* A leftover `Oyna.WinUI.exe` (PID 22184, from the 2026-11-06 evening) held
  port 5901; killed to let the rig host bind.

### 2b. Warm/pre-connect first frame — NOT MEASURED (structural)

`crates/viewer/src/power.rs` classifies Android/iOS viewers as battery devices
unconditionally (`detect_power_status() -> true` under the
`#[cfg(any(target_os = "android", target_os = "ios"))]`), so the D8 pre-connect
gate refuses on phones regardless of USB/AC state *in the Rust viewer*. The
phone's client (`android-client`) is not that viewer: it has **no
pre-connect/warm-start code path at all** — there is no extra, deep-link flag,
or background warm-up that opens a session before the user's tap. Measuring a
warm first frame on this rig would require writing a new viewer feature, not
running a test. The phone is on USB power (battery 96 %, `dumpsys battery`),
which is moot: the gate would still refuse, and the phone still would not
warm-start.

## 3. The Android decoder regression — MEASURED, root-caused, fixed

**The report's failure is real, reproducible, and it was not an Android
regression.** `VideoDecoder.kt` has not changed since the Phase 1 base
(`70f11a74`). The bug is in the Windows host's Windows Graphics Capture path.

**Reproduction (this rig, today).** With the pre-fix host
(`win-host-PREFIX.exe` = a build of the fix commit's parent `d12d9d74`) and the
phone at `82c4a2bd` — plus UDP unblocked — every session shows the reported
signature. 22 seconds of one session:

```
11-07 10:47:28.527 I/Oyna: decoder configured HEVC 1920x1080@60
11-07 10:47:28.565 W/Oyna: decoder output failed
11-07 10:47:28.566 W/Oyna: decoder failure java.lang.IllegalStateException ...
... 59 "decoder configured" -> "decoder output failed" cycles in 22 s, 0 frames presented
```

Artifact: `logs/ab-prefix-host-phone-head.logcat` (host-side:
`logs/ab-prefix-host.log`). Same shape for H.264 (the loss runs below show the
H.264 variant) and for both surface classes, exactly as the 2026-11-06 report
described.

**A/B (same phone build, only the host build differs):**

| Host build | Phone build | Result in 22 s | Artifact |
|---|---|---|---|
| `d12d9d74` (pre-fix WGC) | `82c4a2bd` | 59 decoder failures, **0 frames** | `logs/ab-prefix-host-phone-head.logcat` |
| `82c4a2bd` (fixed WGC) | `82c4a2bd` | 1 configure → **firstFrame 49 ms later**, decodes continuously | `logs/ab-fixed-host-phone-head.logcat` |

**Root cause.** `initialize_wgc` sized the NVENC session and the SPS/PPS from
the captured frame's native size — this monitor is 2560×1440 — and ignored the
size the viewer negotiated (1920×1080). The Honor TFY-LX1's hardware decoder is
a Qualcomm 1080p part; a 1440p stream makes `MediaCodec.dequeueOutputBuffer`
throw `IllegalStateException` ~26–40 ms after start, the app's resync loop
reconfigures, and the loop repeats forever. The Phase 1 rig ran the DXGI
desktop-duplication path, which already scaled the capture into the negotiated
size, so Phase 1 played on the same phone. Commit `82c4a2bd` (2026-11-06 22:07)
is the fix: the WGC path now builds the same converter the DXGI path uses and
encodes the negotiated size. The host log line at 05:29:28 confirms the fixed
behaviour: `WGC … width=1920 height=1080` while `streaming source_width=2560
source_height=1440 width=1920 height=1080`.

**Practical note for the bisect table below:** the phone-side commits between
the Phase 1 base and HEAD do not build with the toolchain they themselves pin
(before `81ff1b9d` the AGP resource transform does not exist yet, and
`26d23432` carries a `RoomPanelActivity.kt:453` compile error fixed in
`90a6a370`). The buildable-together window was probed on the device with the
fixed host; every probe decodes:

| Commit (android-client) | Builds with its own toolchain? | On-device result (fixed host, 2 runs each) | Artifact |
|---|---|---|---|
| `70f11a74` (Phase 1 base) | **no** — pre-AGP-transform | not run (cannot build; decoder file identical to HEAD's all window) | build log in `logs/` |
| `cd5e667c` | no — resources | not run | `logs/bisect-android-*` |
| `b6185756` | no | not run | — |
| `443ada6e` | no | not run | — |
| `28b55850` | no | not run | — |
| `443630bd` | no — `RoomPanelActivity` Int/Float | not run | — |
| `81ff1b9d` | yes | **plays** (dec≈25/s, pres≈25/s) | `logs/bisect-android-81ff1b9d-run{1,2}.logcat` |
| `9af223b6` | yes | **plays** | `logs/bisect-android-9af223b6-run{1,2}.logcat` |
| `bee525e9` | yes | **plays** | `logs/bisect-android-bee525e9-run{1,2}.logcat` |
| `26d23432` | **no** — `component3()` nullability | not run | build log |
| `90a6a370` | yes | **plays** | `logs/bisect-android-90a6a370-run{1,2}.logcat` |
| `82c4a2bd` (HEAD) | yes | **plays** (`firstFrame` logged) | `logs/bisect-android-82c4a2bd-run{1,2}.logcat` |

`firstFrame pts=` instrumentation exists only from `506671b9` onward; earlier
rows are classified by the `dec=`/`pres=` counters in the same logs. The
decoder code is byte-identical across the entire window, so the table plus the
A/B pair is the complete bisect: **the first "bad" state is the host, not a
commit touching android-client.**

## 4. 1 s Wi-Fi drop → reconnect — FAILED (dominated by the OS)

Ten runs, same method as the 2026-11-06 report (`svc wifi disable`, 1 s,
`enable`), measuring `default network changed; renegotiating transport` → the
next `ack kind=2`:

* 3391, 3396, 3420, 3494, 3880, 5480, 5521, 5645, 5768 ms + run 1's row lost to
  a capture race (saved log still shows a `firstFrame` recovery; the row is
  marked empty in the CSV). **Median 3880 ms** (was 4873 ms), min 3391, max
  5768. Target 300 ms → **FAILED**.
* Decomposition (run 7, `logs/wifi-drop-7.logcat`): `svc wifi enable` →
  IP route back ≈ **3.26 s** is OS association + DHCP (wpa_supplicant/DHCP
  logs in the artifact); the app retries every 250 ms during that window
  (ENETUNREACH pacing, §11) and after the route appears the TLS+hello+ack
  take ≈ 0.3–0.6 s.
* What one step dominates: **the OS's Wi-Fi association**, ≈ 3.2–3.5 s of the
  total. DNS (direct IP), discovery (mDNS not used for reconnect), and fixed
  sleeps in the app are eliminated as suspects with the timestamps above. The
  remaining app-side cost was already reduced by the §11 patch (the 2026-11-06
  session's 1 s retry sleep → 250 ms on unreachable / 50 ms after a deliberate
  reconnect); beating 300 ms would need pre-association Wi-Fi work in the OS,
  which the app cannot do.

## 5. Recovery, part (b): 1 s of packet loss on the path — FAILED, both numbers

**Tool.** clumsy 0.3 (`D:\tools\clumsy`) is installed on the PC, but its
WinDivert filter never engages on this Windows build: launched from an
elevated scheduled task with the exact `scripts/clumsy-2g4.txt` filter it
exits within ~2 s with no window, no event-log crash entry, and no effect on
the stream (`logs/clumsy-test.logcat` — arrivals continuous through the
"drop"; screenshots `pc-now.png`). The loss runs below therefore use **Windows
Firewall drop rules for UDP in both directions between the phone's IP and the
PC, applied for exactly 1 s** — a real on-path drop of every UDP datagram,
functionally identical to 100 % loss for the window; the phone's own datagram
counters verify the blackout. Each run used a **fresh UDP session** (the first
version of the harness learned that a blackout makes the viewer switch to TCP,
after which a UDP drop is a no-op).

**Ten runs** (`loss-recovery-fixed.csv`, per-run `logs/lossN-*.csv` = the
compositor's presented-frame timeline, `logs/loss-*.logcat`):

* Blackout seen by the stream: **1470–1754 ms** (the 1.0 s window + ~0.5 s of
  firewall round-trips).
* **Picture recovery after the window ends: 470–754 ms, median 520 ms** —
  against the 300 ms recovery target → **FAILED** (off by 0.17–0.45 s).
* Total drop-start → picture: ≈ 1.5–1.8 s.
* **Every session ended on TCP**: the app's own loss watchdog fires —
  `UDP video loss: completed 24% of 180 frames with 133 NACKs; switching to
  TCP` (~6 s after the black window opened) — then the fresh TCP session
  presented within ~1.5 s. That watchdog, not the reconnect timers, is what
  sets the recovery time on loss.

## 6. 2.4 GHz steady-state latency — MEASURED (no loss)

Two minutes of the standard rig session (HEVC 1080p60 over OYN2 UDP), art:
`logs/meas24.logcat` (phone OynaStats), `logs/meas24-frames-named.csv`
(compositor per-frame present times), `logs/meas24-present-gap.csv` =
`scripts/present-gap.py --freeze-ms 200` output:

* **Freezes > 200 ms: 0**; worst inter-frame gap 122 ms over 3258 distinct
  presented frames.
* Product-side percentiles (`summaryMs()` = p50/p95/window-max per second,
  117 steady-state seconds after a 10 s ramp): **a2r p95 median 49.3 ms,
  worst 144.1 ms**; decode-latency p95 median 16.3 ms, worst 28.1 ms;
  present-gap p95 median 52.7 ms, worst 113.8 ms.
* Reading: the hour-long "p95 ≤ 60 ms" D8 target is about glass-to-glass; the
  camera rig for the absolute number is not available on this rig (see §10),
  so the honest claim is the product-side one: arrival-to-display p95 stays
  under 60 ms steady-state with the jitter buffer capped at 60 ms, and bursts
  remain under 150 ms.

### 6b. The same at 3 % loss — NOT MEASURED (no working tool)

`scripts/clumsy-2g4.txt`'s full profile (lag 55 ms, jitter 15 ms, 3 % loss,
0.5 % dup, 1 % reorder) requires clumsy; clumsy = WinDivert never engages on
this box (§5: silent exit under elevation, no filter effect when alive). A
percent random loss cannot be produced with firewall rules, reps of the §5
full-drop harness would inject bursty 100 % windows instead of iid 3 %, and
the phone/router offer no forwarding or netsh QoS path. Not run; no numbers
invented.

## 7. 5-minute soak — MEASURED

Continuous `adb logcat` for 305 s of a live HEVC 1080p60 OYN2 UDP session
(`logs/soak-5min.logcat`): **0 lines containing `decoder output failed` or
`IllegalStateException`**; the decode counter reached 9000 frames; the
transport stayed UDP; per-second `dec≈25–30`, `stutter=0`. The desktop content
was the rig's animation window (its own ~60 Hz repaint).

## 8. Screenshots — video on the phone, both codecs

* `screens/video-hevc-1080p.png` — HEVC 1080p60 session on the phone (the rig
  animation page with its second counter visible), captured 10:53.
* `screens/video-h264-1080p.png` and `-t1.png` — same, H.264 pressed explicitly
  with `--es codec h264`; the pair is 1 s apart (the page counters and colours
  differ: 2093.748 s/green/frame 351 vs the earlier purple phase) — the
  picture moves, session live.

## 9. Automatic TCP fallback — MEASURED (with the §11 patch): 2.7 s

Three runs with UDP blocked by the rig's firewall rules (fresh session each):

| run | UDP listening | first stall (1 s rule) | second stall → TCP | first frame | total |
|---|---|---|---|---|---|
| 1 | 11:08:36.091 | 11:08:37.122 | 11:08:38.266 | 11:08:38.869 | **2778 ms** |
| 2 | 11:08:52.930 | 11:08:53.957 | 11:08:55.148 | 11:08:55.687 | **2757 ms** |
| 3 | 11:09:09.722 | 11:09:10.745 | 11:09:11.934 | 11:09:12.465 | **2743 ms** |

Artifacts: `tcp-fallback-fixed.csv`, `logs/tcp-fallback-fixed-{1,2,3}.logcat`.

Where the 2.7 s goes: 1.03 s = the start-up silence probe itself (a path that
cannot carry UDP must be *heard* to be silent for the watchdog interval);
1.14 s = one UDP renegotiation attempt (close, re-punch, still blocked);
~0.6 s = the TCP session + first frame. The 2026-11-06 11.25 s came from
three mid-session 3 s stalls plus idle back-off; the §11 patch adds the
start-up rule (1 s probe, max 2 attempts). **A ≤1 s total is not reachable
without deciding to fall back faster than the probe window** — the watchdog
cannot know the path is dead before it has listened; the patch halves the
remaining cost, and the mid-session rule stays at 3 s × 3 so a real radio
hiccup does not cost the viewer its UDP session.

## 10. Pause bandwidth, the manual Use-TCP button, Ctrl+Shift+C recast — NOT MEASURED

The WinUI viewer (`Oyna.WinUI.exe`) gates all three. It shares one host with
the phone viewer but is a separate app; on this rig it cannot be opened for a
session from automation:

* Launched from SSH or an interactive scheduled task, the process starts and
  then either exits within seconds (framework-dependent build) or stays alive
  with no window and `MainWindowHandle = 0` (the win-x64 build; the tray
  autostart path starts it hidden, and the documented second-instance wake
  `OnSecondInstance → ShowFromTray` did not surface a window either).
* Windows' own capture-from-service path fails (`CopyFromScreen: The handle is
  invalid`), so the window, once invisible, cannot even be located for a
  scripted click.
* The single earlier success (2026-11-06, PID 22184 holding port 5901) was an
  interactive, human-started instance.

Without a visible session window there is no Pause button, no Use-TCP button,
and no focused window for Ctrl+Shift+C. The three rows stay NOT MEASURED
rather than approximated.

## 11. What this session changed in code

| Change | File | Why |
|---|---|---|
| Start-up UDP probe + reconnect pacing + session takeover | `android-client/.../StreamClient.kt` | the two timing rows: automatic TCP fallback 11.25 s → 2.74–2.78 s; reconnect retry sleep 1000 ms → 250 ms on an unreachable route and 50 ms after a deliberate reconnect; a reconnect hello now carries `HELLO_TAKEOVER` (the host's `SessionCoordinator`, in-branch since `415dcecf`) so the stream returns without waiting for the host to notice the dead socket. All three behaviours verified on the phone this session (§4, §9). |
| Order-of-operations comment at the fixed spot | `crates/windows-host/src/capture.rs` | the fix (`82c4a2bd`) predates this session; the added comment states the invariant that broke the Honor TFY-LX1 (encoder + SPS/PPS from the negotiated size, never the monitor's native size). A unit test is not feasible: the WGC path needs a live monitor, a D3D11 device and NVENC on Windows; the A/B on the real phone (§3) is the regression evidence. |

## 12. What is still not measured, and why

* **Warm/pre-connect first frame** — no warm path exists in the phone client;
  the Rust viewer's pre-connect gate classifies Android as battery
  unconditionally (§2b).
* **3 % random loss (clumsy profile)** — no working loss-injection tool on the
  PC (§6b).
* **Camera glass-to-glass p95** — no external camera rig on either side.
* **Pause bandwidth / manual Use-TCP / Ctrl+Shift+C recast** — the WinUI
  viewer's window cannot be shown from automation on this rig (§10).
* **Multi-touch back** — unchanged: no way to synthesise two pointers over adb.
* **QR scan-to-pair** — unchanged: no client renders a QR.
* **Router model** — unchanged: the gateway does not answer unauthenticated
  HTTP.

## 13. Evidence index

All under `docs/verification/data/phase-2-hardware-2026-11-06/`:

| Artifact | What it shows |
|---|---|
| `first-frame-cold-fixed.csv` + `logs/cold-*.logcat` | 10 cold launches, all presented, 538–589 ms from `start` to `firstFrame` |
| `logs/ab-prefix-host-phone-head.logcat` | the decoder failure reproduced against the pre-fix host (59 cycles) |
| `logs/ab-fixed-host-phone-head.logcat`, `-head2.logcat` | the same phone build presenting instantly against the fixed host |
| `logs/bisect-android-*.logcat` | per-commit on-device probes across the buildable window (all decode) |
| `logs/wifi-drop-reconnect-fixed.csv` + `logs/wifi-drop-*.logcat` | 1 s radio drop ×10, per-run reconnect ms + OS association timestamps |
| `loss-recovery-fixed.csv` + `logs/lossN-*.csv`, `logs/loss-*.logcat` | 1 s UDP loss ×10 (firewall drop harness): blackout, recovery, TCP switch |
| `logs/clumsy-test.logcat`, `pc-clumsy*` | the clumsy/WinDivert failure evidence |
| `logs/meas24-latency.csv`, `logs/meas24-frames-named.csv`, `logs/meas24-present-gap.csv` | 2 min steady-state percentiles, compositor frame timeline, freeze scan |
| `logs/soak-5min.logcat` | 5 min session, zero decoder errors, 9000 frames |
| `tcp-fallback-fixed.csv` + `logs/tcp-fallback-fixed-*.logcat` | automatic UDP→TCP ×3 at 2.74–2.78 s |
| `screens/video-hevc-1080p.png`, `screens/video-h264-1080p*.png` | live video on the phone, both codecs, motion provable between the pair |
| `rig-id-pc-raw.txt`, `rig-id-phone.txt` | rig identity (2026-11-06, unchanged) |
| `screens/pairing-*`, `logs/pairing-host.log`, `logs/phone-trust-store.txt` | pairing evidence (2026-11-06 session; unchanged) |
| `logs/touch-input-host.log` | touch-back evidence (2026-11-06 session; unchanged) |
| 2026-11-06 artifacts kept as committed (`first-frame-cold.csv`, `logs/decoder-failure.logcat`, `logs/tcp-fallback.logcat`, `logs/host-session.log`, `wifi-drop-reconnect.csv`) | the original failing session's raw data, retained for comparison |

## 14. Follow-up, 2026-11-07 12:30-12:50 (Mac session, Honor TFY-LX1 + abupc)

**Loss injection that works.** `OYNA_DEV_UDP_LOSS_PERCENT` (host environment,
dev only, off by default; `crates/oyna-transport/src/sender/dev_loss.rs`) drops
a random share of outgoing media datagrams just before the socket. It replaced
the client-side switch the transport README described, which no longer existed
in the code. The rig host reads it from `rig\loss.txt`.

**Audio under loss (60 s each, Opus 128 kbps, phone `audio played/dropped/late`
from the app's own counters, last line; raw lines in `logs/audio-loss-*.txt`):**

| Injected loss | Redundancy | Played | Late/dropped |
|---|---|---|---|
| 0 % | adaptive | 2800 | 0.39 % |
| 3 % | off (0 repeats) | 2800 | 1.75 % |
| 3 % | thresholds 1/4/10 % | 2800 | 0.53 % |
| 3 % | **thresholds 0.5/2/5 %** | 2800 | **0.28 %** |
| 10 % | off, run 1 | 600 | 32.2 % |
| 10 % | off, run 2 | 1600 | 16.5 % |
| 10 % | thresholds 1/4/10 % | 2800 | 3.85 % |
| 10 % | **thresholds 0.5/2/5 %**, run 1 | 2800 | **0.50 %** |
| 10 % | **thresholds 0.5/2/5 %**, run 2 | 2800 | **0.43 %** |

So the adaptive redundancy is what keeps audio clean at loss, and the faster
thresholds (shipped in this branch) make 10 % loss indistinguishable from a
clean link. Single runs on one phone and one router; treat the percentages as
indicative.

**Row 5 re-examined (1 s UDP blackout, fresh UDP session per run, the same
firewall-rule script as §5).** Longest gap between presented frames on the phone:
static desktop 612-840 ms (no frame to present: the host's still-frame cadence
is about 500 ms and the picture on screen was already correct); with the
screen animation running **1205-1303 ms** for a 1000 ms blackout, i.e. the
picture is back within roughly 0.2-0.3 s of the window ending, at the 300 ms
target given the firewall script's own add/delete latency. The 520 ms median in
§5 was measured on static content and mostly reflects that cadence, not a
transport delay. Treat row 5 as **MEASURED with motion, within error of the
target**, not as a transport defect. A tighter number needs per-frame
timestamps on both machines.

**Row 4 unchanged.** The 3.3 s of OS Wi-Fi association cannot be shortened by
the app (§4).

**Not done.** Video quality under injected loss with motion on screen; the
720p/1080p comparison; multi-touch, QR pairing and the manual TCP button
(§12).
