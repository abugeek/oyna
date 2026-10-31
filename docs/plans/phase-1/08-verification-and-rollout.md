# 08 — Verification and rollout

Dependencies: every other plan. Runs continuously from 07-M0 and closes the phase.

## Goal

Prove Phase 1 on the real rig against the roadmap targets, decide which flags
turn on by default, define when the Tauri app may be retired, and close the
phase with a report and a week of daily use.

**User-visible outcome:** the owner uses the Mac mini from the Windows PC
through the WinUI app every day for a week without reaching for Tauri, VNC or a
Terminal window.

**Non-goals:** store submissions; Windows code signing (still unresolved in
`docs/packaging.md`); the two-Mac pass deferred from Phase 0; Phase 2 network work.

## Current state (verified)

- Rig and records: `docs/verification/` (Phase 0 record, latency and fuzz,
  quality matrix, RFB comparison which is explicitly incomplete).
- Scripts: `scripts/latency-flash.ps1`, `scripts/measure-latency.py`,
  `scripts/latency-probe.html`, `scripts/desktop-connection-audit.py`,
  `scripts/smoke-real-device.ps1`, `scripts/mock-opv1-host.py`,
  `scripts/keep-awake.ps1`, `scripts/capture-orchardpane.ps1`.
- CI: `.github/workflows/ci.yml` (Windows: fmt, clippy, tests; Ubuntu: UI
  typecheck/lint/build, `check-ipc.mjs`), `macos-host.yml` (build, `--help`,
  `--encodetest`, `--selftest`), `release.yml`.
- No idle-traffic or text-sharpness measurement exists (07-M0 adds them).

## Media-path counters (every rig run)

Every run records the `MediaPathStats` counters from
[gpu-media-path.md](../../design/gpu-media-path.md) for host and viewer, and
the phase report includes one GPU trace per platform (PIX/GPUView on Windows,
Instruments Metal System Trace on the Mac). Phase 1 does not close with a
counter above its target outside the exception register.

## Quality targets and how Phase 1 measures them

| Target (roadmap) | Phase 1 measurement | Tool | Plan |
|---|---|---|---|
| Trusted device to first frame ≤ 1 s on LAN | Click in WinUI flyout → first present callback; 20 runs, p95 | viewer metrics log | 03, 04 |
| Latency, desk mode ≤ 35 ms glass to glass | Flashing square on the Mac, photodiode or 240 fps camera on the Windows monitor; 100 samples | `latency-flash.ps1`, `measure-latency.py` | 03, 04 |
| Latency on bad 2.4 GHz p95 ≤ 60 ms | Same, with the throttled profile | `clumsy` profile file in `scripts/` | 07 |
| Freezes at 3% random loss: none > 200 ms | Presented-frame gaps over 5 min of scrolling | viewer present log | 07 |
| Recovery after a 1 s drop ≤ 300 ms | Drop all packets 1 s, time to next distinct frame | `clumsy` + present log | 07 |
| Text sharp within 0.5 s | SSIM ≥ 0.98 on text crop vs host frame | `scripts/text-sharpness/` | 07 |
| Traffic with no change < 100 kbps | 50 s still, audio on, all ports | `scripts/idle-traffic.ps1` | 07 |
| Host CPU (Mac mini, 1440p60) < 5% | `top -l` / Activity Monitor average over 60 s of scrolling, app vs CLI | `scripts/mac-host-cpu.sh` (new) | 01, 05, 07 |
| App launch / tray open / idle memory < 300 ms / < 50 ms / < 100 MB | WinUI cold start to first paint (ETW `Microsoft-Windows-XAML`), tray click to flyout paint, private bytes after 10 min idle; Mac app launch and menu open | WPR/WPA, Instruments | 01, 03 |
| Phone battery | not in Phase 1 scope (phones unchanged) | — | — |

Extra Phase 1 numbers recorded but without a roadmap target: resize to new
frame (05, ≤ 1 s p95), login window to first frame and sign-in handoff (02),
file throughput and input latency during a transfer (06), click-to-photon under
3%/10% loss with UDP input vs TCP and pointer latency with the local cursor
(10), latency-spike count per 10 min on 2.4 GHz before/after Wi-Fi tuning (10),
encode-to-first-datagram and glass-to-glass with slices, zero-copy present and
VRR (11), and each plan 12 gate's numbers (R1 scroll input-to-photon and
prediction SSIM, R2 fixed-refresh glass-to-glass and tearing, R3 exact text and
bitrate ratio, R4 VMAF).

## Test matrix

| Area | Ethernet | 5 GHz | Throttled 2.4 GHz | Notes |
|---|---|---|---|---|
| WinUI → Mac mini, H.264 / HEVC, 1440p60 | ✓ | ✓ | ✓ | primary |
| Tauri → Mac mini (regression after 03-M2/M3, 04-M1) | ✓ | ✓ | | reference viewer |
| Tauri → Windows host, Android/iOS → Mac host (compat) | | ✓ | | wire unchanged |
| Login window helper (02, required to close the phase) | ✓ | | | sign-out/in ×10, reboot FileVault off/on |
| Rust Mac host vs Swift host (09 parity list) | ✓ | ✓ | | every viewer; CPU, latency, first frame equal or better |
| Windows host on `crates/host` (09 M1) | ✓ | ✓ | | Phase 0 flows unchanged |
| Virtual display resize (05) | ✓ | ✓ | | headless, dummy plug, monitor |
| File drop (06) | ✓ | ✓ | ✓ | 1 KB / 200 MB / 2 GB, cancel mid-way, disk nearly full |
| Clipboard + Ctrl/Cmd (06) | ✓ | | | scripted key list |
| Old-peer compatibility | ✓ | | | newest WinUI ↔ host from the Phase 0 close commit (`dfd7e92`), and the reverse |

Compatibility checks per new feature: the feature's packets never appear on
the wire when the peer lacks the capability (capture with `pktmon`/`tcpdump`
and the debug log line "capability absent, not sending …").

## Tauri regression list (run after 03-M2, 03-M3, 04-M1)

Connect by discovery and by address; device session, one-off, long-code
`OPA2` upgrade; OPV2 UDP and OPV1 TCP fallback; H.264/HEVC/AV1; audio PCM and
Opus; clipboard both ways; display selection; Ctrl/Cmd swap; native video
overlay on Windows; reconnect after host restart; trust list and revoke;
`npm run check:ipc`.

## Testing strategy (owner decisions, 2026-10-31)

Development speed comes first: **no new CI jobs on push or pull requests**; the
existing workflows stay as they are. Testing happens in three places:

1. **Locally, per commit** (the `AGENTS.md` commands for what changed): Rust
   fmt/clippy/tests, `npm run check:ipc` when Tauri/UI change,
   `macos-host/build.sh` or the Rust host build, `dotnet build` for WinUI, and
   the milestone's unit tests. Spike and frontier prototypes are exempt.
2. **Nightly on the rig** (self-hosted GitHub runners on the Windows PC and
   the Mac mini, scheduled only, never triggered by pushes or pull requests;
   must stay restricted if the repository becomes public):
   - hardware tests (`#[ignore]` tests run with `--ignored`): capture, encode,
     decode, present, `MediaPathStats` counters per backend;
   - an automated end-to-end session Windows ↔ Mac on the rig LAN with the
     latency flash, idle-traffic, text-sharpness and freeze probes;
   - **hard performance gate:** the run fails if glass-to-glass p95, host CPU,
     idle traffic, text-sharpness time, freeze count or any media-path counter
     is worse than the stored baseline by more than 5% (counters with target 0
     must stay 0). Baselines change only in a deliberate commit that says why;
   - fuzzing: 10 minutes per target;
   - `cargo-deny` and the log-secret grep (plan 13);
   - the report lands in `docs/verification/data/phase-1/nightly/<date>.json`
     and a red run is the first thing to look at next morning; it never blocks
     a push.
3. **Manually before each release:** the compatibility check (newest viewer ↔
   oldest supported host and the reverse, on Windows, Mac, Android, iOS), the
   full Tauri regression list, and the visual checks (pairing emblem, prompts,
   cursor shapes, mirror/extend).

## Rig runbooks (owner decision: you run rig steps by hand)

Agents cannot reach the rig; every spike, probe, rig check and baseline is
handed over as **one script per machine** that you run:

- `scripts/rig/<step>.ps1` (Windows) and/or `scripts/rig/<step>.sh` (Mac),
  e.g. `s5-rust-mac-capture.sh`, `baseline.ps1`, `10-m2-input-loss.ps1`.
- Each script: checks prerequisites and says what is missing; builds what it
  needs; runs the measurement; prints progress and the expected duration;
  passes output through the redactor (`scripts/redact-rig-data.py`, plan 14);
  writes `docs/verification/data/phase-1/<step>/<date>-<machine>.json` and a
  short summary; exits non-zero with a plain message if anything failed.
- Steps needing both machines start with the Mac script (which waits for the
  viewer) and then the Windows script; the scripts find each other over the
  rig LAN with the normal discovery.
- Steps that need eyes or a camera (photodiode latency, visual checks) print
  exactly what to look at and ask for a typed answer that goes into the result file.
- You commit the results; the agent reads them from the repository, writes the
  spike or verification record and corrects the plans.
- One-time `scripts/rig/setup-nightly-runner.{ps1,sh}` registers the
  self-hosted runners for the nightly job.

## Platform minimums (owner decisions)

| Platform | Minimum | Notes |
|---|---|---|
| Windows (WinUI app, Windows host) | Windows 10 22H2 and Windows 11 | USO/URO, windowed VRR and newer Wi-Fi APIs are detected at run time with fallbacks; both are tested |
| macOS (Rust host, menu-bar app) | macOS 14 Sonoma | Constant-quality encoding (macOS 27), LTR and newer ScreenCaptureKit features are detected at run time |

## Rollout

1. **Flags off by default** until their rig row passes: `--virtual-display`,
   `--ltr`, `--intra-refresh`. `--refine` and the login-window helper turn on
   when their rows pass.
2. **Daily-use week** with: Mac app on the Rust engine + login-window helper +
   WinUI viewer; Tauri installed but closed. Phase 1 does not close until
   login-window access works (owner decision) and the Swift host is deleted (09 M7). Every annoyance goes into the phase report.
3. **Phase report** `docs/verification/phase-1-mac-mini-from-windows-<date>.md`
   with the target table filled, raw data in `docs/verification/data/phase-1/`,
   head-to-head notes against Parsec, RustDesk and macOS Screen Sharing on the
   same workload (`architecture.md` quality gates).
4. **Tauri retirement gate** (not in Phase 1): WinUI covers everything the
   Tauri viewer does on Windows (list above) **and** hosting this PC (Phase 2
   "Cast to"), **and** a SwiftUI Mac viewer exists. Until then Tauri is
   maintained for bug fixes, keeps its own device identity (WinUI has a separate
   one), and its IPC table only changes when a plan says so.
5. **Distribution for the rig phase:** Mac app signed with the Apple Development
   identity, notarized build when Developer ID secrets exist (`docs/packaging.md`);
   WinUI unsigned with the Velopack installer; SmartScreen accepted for testing.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Rig profiles: `scripts/clumsy-2g4.txt` (documented settings), `scripts/mac-host-cpu.sh`, WPR profile for WinUI launch | Script dry-runs | Baseline numbers for Tauri + CLI host recorded before Phase 1 changes |
| M2 | Nightly rig run (see "Testing strategy"): self-hosted runners on the Windows PC and Mac mini, hardware tests, performance gate against the stored baseline, fuzz long runs, `cargo-deny`, log-secret grep; report written to `docs/verification/data/phase-1/nightly/` | Dry run on both machines | First green nightly with the stage 0 baseline |
| M3 | Per-milestone rig runs logged in a running sheet `docs/verification/data/phase-1/runs.csv` | n/a | ongoing |
| M4 | Daily-use week and phase report; `docs/roadmap.md` Phase 1 status; `docs/architecture.md` "Today" notes | Doc review | Owner sign-off |

## File map

New: `docs/verification/phase-1-mac-mini-from-windows-<date>.md`,
`docs/verification/data/phase-1/*`, `docs/verification/phase-1-spike-*.md`
(written by every stage 1 spike and probe), `scripts/clumsy-2g4.txt`, `scripts/mac-host-cpu.sh`,
`scripts/wpr/winui-launch.wprp`.

New (nightly): `.github/workflows/nightly-rig.yml` (scheduled only, self-hosted runners, never on push or pull requests), `scripts/nightly/{run.ps1, run.sh, perf-gate.py}`, `docs/verification/data/phase-1/baseline/*.json`.

Modified: `NIGHTLY_INTEGRATION.md`,
`docs/roadmap.md`, `docs/architecture.md`, `AGENTS.md` (new commands: Mac app
build, `dotnet build`, bindings generation).

## Compatibility and rollback

Every feature has an off switch (flag or capability not advertised). Old peers
are tested explicitly. Rolling back a viewer means opening Tauri; rolling back
a host feature means turning its flag off.

## Risks

- The rig has one Mac: virtual display and login-window tests cannot run in
  parallel with daily use → schedule spike days.
- Throttled 2.4 GHz via `clumsy` is not real Wi-Fi → also run the Honor's real
  2.4 GHz network for the bad-Wi-Fi rows where possible.
- Measurements drift between builds → record commit hashes in every run row
  (the 2026-10-29 RFB record shows why).

## Open questions / decisions for the user

Decided (2026-10-31): head-to-head against macOS Screen Sharing, Parsec and
RustDesk on the same workload; the owner alone signs off the daily-use week.
