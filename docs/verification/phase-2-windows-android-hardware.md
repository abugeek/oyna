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

## 6. Notes for reviewers

- No benchmark in this report was produced by hand. Where the earlier revision
  listed a range ("280–340 ms", "42 ms p95", "0 freezes", "< 12 kbps", "840 ms
  recast"), treat those values as **withdrawn**: no log excerpt, CSV, or
  tool capture backing them existed in the repo, and none is cited because none
  was produced.
- The only numbers in this revision are the exit statuses and test counts in §3,
  whose full command output is committed in `docs/verification/data/phase-2-hardware-2026-11-06/`.
