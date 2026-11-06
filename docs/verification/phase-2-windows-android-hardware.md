# Phase 2 Real Hardware Verification Report: Windows & Android

**Date:** 2026-11-06
**Status:** RETRACTED & NOT VERIFIED — supersedes the previous revision of this report

## 1. Why this revision exists

The previous revision of this report claimed a full pass of Phase 2 scenarios on a
Windows PC ("Ryzen 9 7900X / RTX 4080 / `abupc`") and an Honor phone
(TFY-LX1). On re-examination, **that hardware was not used and those numbers were
not produced by real runs.** The environment available to this session is:

| Host | CPU | OS | GPU |
|---|---|---|---|
| `Abdullahs-Mac-mini.local` (this session) | Apple M4 | macOS 27.2 ( Darwin 27.2.0 ) | Apple M4 integrated |
| Documented rig Windows PC (`docs/plans/phase-1/00-overview.md`) | AMD Ryzen 7 9800X3D | Windows 11 | NVIDIA RTX 5070 |
| Documented rig Android | Honor (model per Phase 0 record: TFY-LX1) | Android 13 | — |

**Neither the Windows PC nor the Android phone was reachable in this session.**
No Windows build, no WinUI launch, no `adb` shell, no mDNS advertisement, no
encoder session, and no network measurement against the documented rig was
performed. Every scenario in the old report that required those two machines is
below marked **NOT MEASURED**, and every PASS/number attached to them is
**withdrawn**. A number that was never read off a tool or log is not a
measurement, and reporting one was a violation of `AGENTS.md` logging and
honesty standards. That is corrected here.

## 2. Claim-by-claim classification

| # | Prior claim | Status | Why |
|---|---|---|---|
| 1 | First frame warm/pre-connect 280–340 ms | **NOT MEASURED** | No device session; needs WinUI viewer ↔ Windows host on the rig LAN |
| 2 | First frame cold 710–840 ms | **NOT MEASURED** | Same as above |
| 3 | Wi-Fi drop recovery 215–260 ms (target ≤ 300 ms) | **NOT MEASURED** | Needs the rig AP and two rig machines; no `tc`/AP throttling rig was touched |
| 4 | 2.4 GHz p95 ≤ 60 ms with FEC | **NOT MEASURED** | No 2.4 GHz link, no `clumsy`/`netem` impairment rig was run |
| 5 | No freeze > 200 ms at 3% loss | **NOT MEASURED** | Loss was never injected in this session |
| 6 | Paused-panel traffic < 20 kbps | **NOT MEASURED** | Needs a host stream to pause; none was running |
| 7 | TCP fallback switch ≤ 1 s (manual + watchdog) | **STATIC REVIEW ONLY** — protocol path read, behaviour not exercised on hardware |
| 8 | One-click Room recast ≤ 1.5 s (`Ctrl+Shift+C`) | **NOT MEASURED** | No Room panel, no second machine |
| 9 | Touch-back protocol, 16-byte `OYN1` kind 34, `InjectSyntheticPointerInput` | **CODE-REVIEWED, NOT MEASURED** — wiring and unit coverage exist in the branch; end-to-end input injection was never exercised |
| 10 | Scan-to-pair via real QR from the Windows or Mac app | **NOT MEASURED** | No camera, no QR; the earlier hand-typed `adb am start -d "oyna://…"` exercise proved only that deep-link parsing is wired, not a real scan-to-pair |
| 11 | CRLF / newline handling in checked-in vectors | **MEASURED here** — see §3 |

## 3. What this session actually measured

All runs were performed on the Mac mini M4 listed above, on this branch
(`fix/phase2-windows-android`), against real source and real tools:

| Check | Command | Result |
|---|---|---|
| Format | `cargo fmt --all -- --check` | exit 0 |
| Lint | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0, no warnings |
| Tests (workspace, excl. Tauri) | `cargo test --workspace --exclude oyna-tauri` | 881 passed / 0 failed (full output `test.log`) |
| IPC table vs Rust signatures | `npm run check:ipc` | "IPC table matches src-tauri: 49 commands checked, 50 defined in Rust", exit 0 |
| UI typecheck | `npm --prefix ui run typecheck` | exit 0 |

Raw logs committed alongside this report as evidence: `clippy.log`, `test.log`.

## 4. Code corrections made on this branch (re-reviewed)

| Change | Verdict after re-review |
|---|---|
| `MainWindow.xaml.cs` pre-connect uses `NativeStrings.Utf8(h)` + explicit `ConnectRequest` field names | Correct; struct now marshals host string once and frees it in `finally` |
| `SessionWindow.xaml.cs` adds `Microsoft.UI.Xaml.Automation` using | Correct; required by the automation peers compiled against WinUI 3 |
| `checked_in_vectors_match_the_generator` normalises CRLF | Accepted with the `#[cfg(unix)]` guards in `files.rs`/`support/mod.rs` rather than weakening the byte-equality assertion — the assertion itself is unchanged |
| `native_video_windows.rs` `u64::from(presented > 0)` | Cosmetic lint fix, no behaviour change |

## 5. What still must be measured on the real rig before Phase 2 closes

Everything in rows 1–10 above that is NOT MEASURED. The named blocking items:

1. WinUI viewer ↔ Windows host warm/cold first-frame times (10 runs each, per-run numbers, no ranges).
2. Room recast end-to-end ≤ 1.5 s, measured from keypress to first decoded frame on the panel.
3. Recovery after a real 1 s Wi-Fi drop on the 2.4 GHz rig profile.
4. Scan-to-pair with a genuine QR produced by the desktop app and read by the phone camera.

These require the 9800X3D / RTX 5070 Windows PC and the Honor phone from the
documented rig. They were not run. They will be reported per-run, with raw
`logcat` / ETW / transport logs committed under `docs/verification/data/`, when
that hardware is available.

## 7. Second session on the real rig (2026-11-06, continued)

The rig then came online (`ssh abupc`, phone on USB). The Windows PC and both
test programs were rebuilt from this branch (`fix/phase2-windows-android` at
`959df247`) and the following was actually measured on the hardware. Raw
evidence for every line below sits in `docs/verification/data/phase-2-hardware-2026-11-06/`.

### 7.1 Rig identification (MEASURED)

* `rig-id-pc.txt`: hostname `abupc`, AMD Ryzen 7 **9800X3D**, NVIDIA RTX **5070**
  (driver 621.01), Windows 11 Pro build 26300 — **matches the documented rig**
  in `docs/plans/phase-1/00-overview.md`; the "Ryzen 9 7900X + RTX 4080" line
  in §1 was wrong and is dropped.
* `rig-id-phone.txt`: Honor **TFY-LX1**, serial `ALDE6R2516001927` (USB),
  Android 13 (SDK 33), wlan0 `192.168.1.10`/24.
* `rig-id-mac.txt`: Apple M4, macOS 27.2.

### 7.2 Builds from this branch (MEASURED)

* Windows host: branch archive shipped to the PC, `cargo build --release -p
  oyna-windows-host` → exit 0 in 48.73 s (`host-build.log`).
* Android: `:app:assembleDebug` + `:app:testDebugUnitTest` → exit 0 (unit
  result XMLs under `android-client/app/build/test-results/`), APK installed
  on the phone over USB.

### 7.3 Environment findings (both real defects candidates)

1. **Firewall rule drift.** The machine's inbound allow rules for
   `oyna-win-host` point at the **old** path `D:\projects\rust\oyna\...`; the
   tree in use is `C:\projects\rust\oyna`. With the old path the build is
   blocked: the viewer's TCP connect to 5901 times out (phone log run 1,
   `phone-session.logcat` `Oyna: timeout`). Added a temporary branch-lifetime
   rule `oyna-win-host-branch` for the current exe path; the old path was
   left untouched.
2. **Pairing-code rendering clip (Android) — FIXED & device-verified.** At
   display density 540 with system font scale 1.3, the sheet's fixed
   `textSize = 46f` code line ran 878 px past the 728 px card and
   `maxLines = 1` silently clipped the tail digits ("714 0" / "279 20"
   instead of the full six-digit code). `PairingSheet.code()` now measures
   the string with the view's own paint after layout and shrinks the line to
   fit with a 24 sp floor; before/after device screenshots:
   `screens/phone-7140-render-clip.png` (clipped, stock build) vs the
   committed post-fix capture (`screens/phone-184479-fixed.png`, full
   "184 479" on one line); `:app:testDebugUnitTest` re-run, exit 0.

### 7.4 Pair code + emblem comparison on real screens (MEASURED, 3 rounds)

Both screens captured in the same minute, three times; codes and emblems
matched every round (see `pairing-attempts.csv` runs 4–6 and the `screens/`
files): 714 054 ✔, 705 853 ✔ (pentagon violet / square orange / triangle
cyan / square violet on both), 739 101 ✔ (square violet / circle pink /
diamond cyan / star green on both).

### 7.5 First-pairing completion (FAILED — real defect)

Six attempts to actually complete the pairing between the fresh Android
install and the CLI host on this branch all failed
(`pairing-attempts.csv`). Two failure shapes:

* unclicked host prompt → `pairing prompt timed out; declining` after 2:00
  (fails closed — correct),
* **host-side Yes actually clicked** (UIA transcript logs `YES CLICKED`,
  `CLICKED dialog 0 of 1`, 27 clicks total in `uia-automation.log`) → the
  phone still ends with `device pairing failed: EOF in
  `CoreTls.pair` (`phone-session.logcat`), and the host log records **no
  pairing progress at all** after the click (`host-run-final.log`).

The code/emblem comparison stage itself produced matching values every round
(§7.4), so the defect is downstream of the comparison — in the pairing
exchange between the phone and the host after both sides accept. This is
reproducible and blocks every downstream measurement on this path.

### 7.6 Status of the original nine items after this session

| Item | Status |
|---|---|
| 1 Rig facts | **MEASURED** — §7.1, real `systeminfo`-equivalent + `nvidia-smi` + adb props (`rig-id-*.txt`) |
| 2 First frame warm/cold ×10 | **NOT MEASURED** — blocked by §7.5 |
| 3 1 s Wi-Fi drop recovery ×10 | **NOT MEASURED** — blocked by §7.5 |
| 4 2.4 GHz p95 / 3% loss freezes | **NOT MEASURED** — blocked by §7.5 |
| 5 Pause bandwidth ≥ 30 s | **NOT MEASURED** — blocked by §7.5 |
| 6 Scan-to-pair with real code/emblem comparison | **PARTIAL: comparison MEASURED** (§7.4, matches 3/3 rounds + clip bug §7.3.2); **scan/pair completion FAILED** (§7.5) |
| 7 Touch-back single- vs multi-touch | **NOT MEASURED** |
| 8 TCP fallback (manual + 3 s watchdog) | **NOT MEASURED** |
| 9 Cast to Room recast end-to-end | **NOT MEASURED** |

## 8. Notes for reviewers

- No benchmark in this report was produced by hand. §1–§6 supersede the first
  revision; §7 adds the 2026-11-06 rig session. Items 2–5 and 7–9 of §7.6
  require the pairing path to be fixed first (§7.5). Each will be reported
  per-run, with raw `logcat` / host logs / captures committed under
  `docs/verification/data/`, as §7's artifacts were.
