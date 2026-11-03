# Phase 1 report (draft, 2026-11-03)

Status: **engineering complete for the Core + Quality scope, and the internal pilot build (0.2.2) is ready; the daily-use week
(finishes 2026-11-09) and code signing are the only gates left.** The ledger in
[`PROGRESS.md`](PROGRESS.md) is the source of truth for every row cited here;
this file records the numbers and the story a reader needs.

## What Phase 1 ships

A Mac mini used from a Windows PC as if it were the local desktop:

- **Host:** the Rust engine (`crates/host` + `crates/host-macos`) inside the
  menu-bar app, ScreenCaptureKit capture, VideoToolbox H.264/HEVC (Opus audio),
  1440p60, OYN1 control + OYN2 UDP media with per-session keys.
- **Viewer:** the WinUI 3 app (`windows-app/Oyna.WinUI`) with the native D3D11
  presenter, Opus/PCM audio, UDP input, file drop, resume, and a trust store.
- **Pairing:** a comparison code (six digits + four emblems) on both sides;
  trusted devices connect without a prompt; one-off visitors get a consent
  prompt, ten-second control delay and a per-transfer file prompt.
- **Security:** central permission table, fuzzed parsers, risky-file prompts,
  threat model and audit scope (SEC3/4/6/9).
- **Accessibility:** automation names/IDs, live regions, text scaling, AX1
  string tables, and a VoiceOver-only pass.

## Measured against the roadmap targets

| Target | Measured | Status |
|---|---|---|
| Trusted device to first frame ≤ 1 s on LAN | viewer `resumed after 4693 ms` after a **host restart** (not a cold connect); cold first frame not re-timed this batch | partial |
| DesK mode latency ≤ 35 ms glass to glass | host-side `rtt p95 5.3–8 ms`, `encode p95 10.2–12.1 ms`, `transit p95 34–43 ms`, frame age p95 46–59 ms; the photodiode run was not repeated | not re-measured |
| Text sharp within 0.5 s | stopped frame at the viewer **60 ms** after the stop; refinement keyframe **441 ms**; SSIM **0.857** (see caveat) | caveat |
| Traffic with no change < 100 kbps | a 60 s sample of the sender stats was **flat (0 bytes)**; earlier idle `encoded=3 unchanged=94` per 30 s | pass |
| Freezes > 200 ms: none | 8 s scroll: 127 sampled frames, worst gap **70 ms**, zero freezes | pass |
| Recovery after a 1 s drop ≤ 300 ms | not re-run this batch (clumsy absent) | not measured |
| File throughput / input during transfer | 200 MB ≈ 5–6 s (~35–40 MB/s), 2 GB ≈ 60 s (~34 MB/s); viewer rtt p95 **20–24 ms** during the bulk | pass |
| Host CPU < 5 % at 1440p60 | not re-measured this batch (`scripts/mac-host-cpu.sh` exists) | owed |
| WK1 power assertion | held **1 h 16 min**, no sleep events, released on session end | pass |
| Soak (40 min, restarts) | **5 cycles (3 host restarts, 2 steady)**: 0 control-link failures, 0 pong stalls, 0 zombie sessions, loss 0.1 %, `pongs` 1914 → 9607 (~4/s), host RSS 109.5 → 112.8 MB with no growth | pass |

**Sharpness caveat.** The 0.98 target assumes one CSS pixel per frame pixel.
The viewer presents a 2560×1440 stream at 2283×1284, and a *lossless* resample
of the same crop scores 0.935, so 0.98 is unreachable on this panel; the codec
and scaler account for the remaining 0.08 (0.857). The pipeline itself delivers
the final stopped frame in ~60 ms and the refinement in 441 ms.

## Defects found and fixed by the close-out

These were not in the plans; measuring and using the product surfaced them.

1. **The last frame of a scroll could be missing for 1.9 s.** The still pass
   was gated on ABR being below target, ScreenCaptureKit's idle callbacks are
   over a second apart, and the detector only ran when a packet ticked the
   session loop. Now the pass is unconditional, a forced keyframe is encoded on
   the capture's 50 ms poll, and the detector runs on its own 100 ms timer with
   the capture's motion counter.
2. **The viewer asked for an IDR after every quiet period** (a false stall),
   which keyframed an idle desktop every couple of seconds and kept re-arming
   the host's still detector. The stall check now requires a frame that
   produced no output.
3. **The WinUI window stretched the stream** (a 2560×1440 picture in a
   2480×1284 client: 3 % wider, 11 % shorter than life). One scale drives both
   axes, and the presenter letterboxes other aspects.
4. **A declined file transfer was reported as `noPermission`**, telling the
   viewer the device may never send files; it now answers `declined`.
5. **The login-window toggle hid its failures and could wedge on a stale
   helper identity.** The daemon's reason is surfaced, and an identity that is
   a copy of the app's own key is forgotten and recreated once.
6. **The soak harness still parsed the Swift host's log lines**, so the first
   restart always failed. It reads the Rust engine log now.

## Blocked or residual

- **09-M3 live system audio:** macOS 27.2 stops the audio tap after 62 buffers
  (~1.3 s) while screen output continues. Encoder and wire path are proven;
  needs an OS fix or an Apple report.
- **Code signing / distribution:** no Windows certificate, no Developer ID, no
  notary profile. `dist/Oyna-0.1.0.dmg` and `SHA256SUMS` are built and
  verified but unsigned beyond the Apple Development identity.
- **R1 privilege split:** the login-window helper is one root-context binary,
  not the planned media/net split (documented in the threat model).
- **Revoke race (minor):** a reconnect that lands while the revoke's password
  prompt is still open succeeds; the store updates when the prompt returns.
- **Sharpness metric:** the 0.98 definition needs a 1:1 presentation to be
  meaningful; the phase report should change the target or the rig, not the
  codec.
- **Clumsy runs** (3 % loss typing, 1 s drop recovery) were waived from the
  close-out; the deterministic relay tests cover loss and reordering.

## Deferred to Phase 2 (owner ruling)

Plan 05 (virtual display), plan 20 (shared Mac use), R2–R4, plan 11, 04-M5..M7,
SC2–SC4, MD3, the Tauri retirement, spikes and mobile clients, and R1's host
`MotionHint`/region limiting (the opt-in whole-frame prototype ships).

## How the numbers were produced

- Sharpness/freezes: `scripts/text-sharpness/workload.html` + `ssim.py`,
  `scripts/present-gap.py`, and the WinUI presenter's frame series
  (`OYNA_NATIVE_WIN_DUMP=series`, PTS in the file names, every fourth frame
  plus the first after an idle gap).
- Idle/power: `pmset -g assertions`, `pmset -g log`, the sender stats.
- Files: `crates/viewer/examples/visitor_send.rs` from the PC over Wi-Fi.
- Soak: `scripts/soak-session.sh --minutes 40 --cycle 8`, output under
  `docs/verification/data/phase-1/soak-2026-11-03/`.
- Every run left its logs in `~/Library/Logs/Oyna/` (Mac) and
  `%LOCALAPPDATA%\Oyna\logs\` (PC).

## Pilot readiness (internal, 0.2.2)

A first user gets a folder with `Oyna-0.2.2.dmg`, `Oyna-Setup.exe`
(and a portable zip), `first-users.md`, `README.md`, `SHA256SUMS` and the
`UNSIGNED-BUILD.txt` note. Both apps are unsigned by design; the guide covers
the Gatekeeper and SmartScreen steps.

- **Copy diagnostics** in both apps: state, permissions, versions, log paths and
  the recent log tail; pasted by the person, nothing uploaded.
- **Windows first run** now carries a three-step setup guide above the computer
  list (install the Mac app, pair from the Mac menu, compare the code/emblems).
- **One version** on both sides (0.2.2), built from `VERSION`, with the Windows
  package built by `release-windows.ps1 -Unsigned` and installed over the
  previous build on the rig (the trust record and device identity survived;
  the viewer authenticated as `dev#2de371` afterwards).
- **Verified as installed:** Mac `0.2.2` opens, serves, and its diagnostics read
  `Oyna 0.2.2`; Windows `0.2.2` installs silently, starts, discovers the
  Mac, and the diagnostics read `Oyna 0.2.2+64534ada…`.

Still true for a public release: signing/notarization, an update feed, and a
download page. Those are outside the internal pilot.

## Phase 1.5 — one app per platform (0.3.2)

Owner decision on 2026-11-03: unify both desktop platforms before the
daily-use week. `docs/plans/phase-1.5-one-app.md` is the record. Both halves
shipped in one batch; the week starts from `dist/pilot` 0.3.2.

- **Windows:** the WinUI app now hosts as well as views. `oyna-win-ffi` ABI 4
  starts the engine in-process with a caller observer; the **Share this PC**
  panel shows port, viewers, trusted devices and **Allow a new device…**.
- **macOS:** the menu-bar app now views as well as hosts. **Devices…** discovers
  hosts, pairs with the same six digits and emblems, opens a session window,
  decodes HEVC/H.264 with VideoToolbox and forwards pointer and keyboard.
- **One identity per device:** Windows host and viewer both use
  `%LOCALAPPDATA%\OynaData\device`; Mac host and viewer both use the same
  Keychain identity and trust directory. A pairing in one direction is visible
  to the other, which removed the second code comparison.
- **Bugs found and fixed while proving the reverse direction:**
  - DXGI Desktop Duplication returned a black desktop on this rig (RTX 5070,
    driver 621.01). Capture now defaults to **Windows Graphics Capture** in a
    worker process; the package ships `oyna-win-host.exe` for it.
  - The first WinUI host identity was inside the Velopack install root; the
    0.3.0 update wiped it. Both roles now use `OynaData`, with the viewer.
  - The Mac viewer's first renderer pushed frames into a second renderer that
    no view owned (black window). One renderer, one view; explicit
    `VTDecompressionSession` decode and `CGImage` presentation.
  - `AVSampleBufferDisplayLayer` reported `.rendering` while staying black on
    macOS 27; the explicit decode path is both visible and screenshot-testable.
  - The trust store asked for Windows Hello/Keychain on every restart to send
    the same "Introduce your devices" records. It now excludes this device
    from its own introductions and persists what each peer already received.
    A first-user Mac + PC store has nothing to introduce (covered by a test);
    the rig's older revocation records needed one approval, and the next
    restart + reconnect completed with no prompt.
  - A second Connect on the Mac opened a second session, leaving the first
    window orphaned and the PC showing two viewers. One session at a time now:
    a repeat Connect brings the open window forward.
- **Verified:** Mac viewer → Windows host 0.3.2 authenticated as the paired
  device; 2560×1440 HEVC 60 fps over TLS + OYN2/UDP presented; a remote click
  closed Task Manager on the PC. Windows viewer → Mac host is unchanged.
  `cargo test -p oyna-core` (106) and the FFI layout tests (15) pass.
  0.3.0 → 0.3.1 and 0.3.1 → 0.3.2 installs left `OynaData\device` timestamps unchanged.
- **Naming (0.3.4):** the product is Oyna on every platform. The Mac bundle is
  `Oyna.app`, the DMG is `Oyna-<version>.dmg`, the Windows artifacts are
  `Oyna-Setup.exe`/`Oyna-Portable.zip`, Android's label and log tag are Oyna.
  Internal identifiers that hold grants and identity (`dev.oyna.hostapp`, the
  Keychain item, the support folder) stay on purpose; renaming them would drop
  Screen Recording/Accessibility and the Keychain ACL and force prompts.
- **Mac viewer audio (0.3.4):** `host-ffi` decodes Opus to PCM and AVFoundation
  plays it; verified against the Windows host at ~100 packets/s, 48 kHz stereo.
- **Windows host audio (0.3.4):** virtual mixers can own the default endpoint
  and leave WASAPI loopback empty. The host opens every active render endpoint
  and the first one that actually produces packets owns the session (physical
  endpoints first); the synced log names it. Verified with SteelSeries Sonar
  as the Windows default: the AB13X USB endpoint owned the mix and the Mac
  viewer played 305 packets in 6 s.
- **One engine (0.3.4):** the Swift engine and the engine toggle are gone from
  the app; only the login-window CLI still uses Swift.
- **Still open:** file drop from the Mac viewer, AV1 in the Mac viewer, the
  first Windows Hello approval when a trusted-device record set changes, the
  Windows CLI login-window port (09-M7), public signing/notarization, an update
  feed and a download page.
