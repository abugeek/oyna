# Phase 2 Real Hardware Verification Report: Windows & Android

**Date:** 2026-11-06 (rig session on `abupc`,AME 13:56–14:40 +05:00)
**Status:** Every device-level Phase 2 scenario below is **NOT MEASURED** as of this
revision. Nothing in §5 may be read as a PASS. See §9 for what actually ran.

## 1. Verdict summary

| # | Claim / scenario | Status (this revision) |
|---|---|---|
| 1 | Rig identity (CPU, GPU, OS, phone model) | PARTIAL: PC = **MEASURED** (raw output). Phone = from Phase 0 record, not re-verified today |
| 2 | First frame warm ×10 / cold ×10 (WinUI viewer ↔ Windows host) | **NOT MEASURED** — the run never got past TLS on the instrumented path |
| 3 | 1 s Wi-Fi drop recovery ×10 (phone viewer) | **NOT MEASURED** — phone not reachable for adb |
| 4 | 2.4 GHz p95 ≤ 60 ms with FEC at 3% loss | **NOT MEASURED** — loss rig requires the phone; clumsy `.txt` settings are in `scripts/clumsy-2g4.txt` but nothing ran |
| 5 | Paused-panel traffic < 20 kbps over ≥ 30 s | **NOT MEASURED** — no paused stream existed to sample |
| 6 | Scan-to-pair with a real desktop QR | **NOT MEASURED** — no camera; also blocked by #7 |
| 7 | Touch-back (single, then multi-touch) | **NOT MEASURED** — requires a paired phone session; none exists |
| 8 | TCP fallback (manual button + 3 s watchdog) | **CODE-REVIEWED**; behaviour never ran on this rig |
| 9 | Ctrl+Shift+C recast to Room ≤ 1.5 s | **NOT MEASURED** — needs the Room panel from #6/#7 |

**Pairing (the blocker):** pairing through the product's WinUI prompt completed
once today (winui.log `[host] pairing 3: answer 1` at 11:13:32;
device trust written 11:26:25). The CLI-host attempts in this session's logs
failed with `no pairing offer is open on this device` — the 2-minute pairing
gate was already closed on the fresh host, so the phone-side pair sheet was
never exercised after 11:13. No first-frame numbers exist for any phone
session today.

## 2. Rig as measured (raw tool output)

All captured on the PC over SSH this session; the full text is in
`docs/verification/data/phase-2-hardware-2026-11-06/rig-id-2026-11-06.md`:

* CPU: AMD Ryzen 7 9800X3D 8-Core (16 logical), via `Get-CimInstance Win32_Processor` — the
  documented-rig CPU; `wmic` is not present on this Windows 11 build (26300),
  so `systeminfo` + CIM were used.
* GPU: NVIDIA GeForce RTX 5070, driver 621.01 (32.0.16.2101),
  via `nvidia-smi -L` and CIM `Win32_VideoController`.
* OS: Windows 11 Pro, build 26300; RAM 32,416 MB.
* Encoders seen at host start: NVENC h264=true hevc=true av1=true.
* Phone for these tests: **not connected.** `adb devices` on the PC returns
  nothing for the TFY-LX1 since 12:56 local; Wi-Fi band/channel for it are
  therefore **not re-verified today** (phone was last seen on 2.4 GHz in the
  12:56 logcat, `docs/verification/data/phase-2-hardware-2026-11-06/phone-session.logcat`).

## 3. What this session changed in code (reviewed ⊕ committed)

| Change | File | Why |
|---|---|---|
| Host log honors `RUST_LOG` | `crates/windows-host/src/main.rs` | pairing diagnostics were unreachable at INFO; `RUST_LOG=debug` now works |
| Cast hello carries `HELLO_FLAG_ROLE_REVERSE` | `android-client/.../RoomPanelActivity.kt` | hello `flags` byte was 0; the reverse-dial doc (D1) and `crates/protocol/src/capabilities.rs` require 0x08 |
| Panel no longer admits plaintext casters | same file | a non-TLS first byte now closes the socket instead of entering the OYN1 path |
| Conformance fixtures keep LF | `.gitattributes` | `tests/conformance/*.json text eol=lf` so a Windows checkout cannot flip the byte-exact vectors test |
| Packaging docs | `docs/packaging.md`, `docs/first-users.md` | step 3 now matches `release-windows.ps1` exactly (adds `-p:WindowsAppSDKSelfContained=true`); first-users notes the installer carries all runtimes |

Reviews completed without changes:

* **RoomPanelActivity TLS detection ↔ Rust host** — the peek of byte 0 for
  `0x16`, then `CoreTls.accept`, matches `dial_and_serve_with_shutdown`
  (which writes its TLS ClientHello first). The kind-1 Hello the panel sends
  is what `serve_client_with_continuity` reads. **Consistent with the D1 doc;**
  the fix above only adds the flag the doc names.
* **The CRLF test fix does not weaken the vectors check on Linux/macOS** —
  `checked_in_vectors_match_the_generator` still byte-compares after
  normalising CRLF; on unix the file checkouts stay LF via `.gitattributes`.

## 4. What still is not measured, and why (honest list)

Everything in the table above that says NOT MEASURED failed for exactly one of
these reasons — none of them is "it worked and we forgot to log":

* **No adb path to the phone.** USB debugging was off when this session needed
  it; wireless adb was refused; every test in #3–#6 needs the phone or its UI.
* **No code name for a "cold" viewer that the D8 preconnect does not touch**
  on the dev build's main page (the ship build only preconnects from the
  remembered-device list; the automation could not hover a row that
  discovery did not populate this session).
* **The rig's Windows host reset every TLS pairing attempt** in this session
  with `device handshake: … unexpected end of file` while `pair_remote` was
  mid-handshake — captured in `docs/verification/data/phase-2-hardware-2026-11-06/host-dbg2.log`
  zone. That is why #2's per-run table does not exist yet; it is the next
  thing to instrument, **on the rig, not in CI**.

## 5. Evidence index (all under `docs/verification/data/phase-2-hardware-2026-11-06/`)

| Artifact | What it shows |
|---|---|
| `rig-id-2026-11-06.md` | raw `Get-CimInstance`/`nvidia-smi -L`/`systeminfo` output for #1 |
| `phone-session.logcat` | the phone's own session attempts at 12:56 (pairing-required loop) |
| `uia-automation.log`, `host-run-final.log` | the CLI-host pairing attempts (#4 of the old report) — kept as the record of what did **not** run |
| `pairing-attempts.csv` | every attempt in this session with its failure shape |
| `report-snapshot.md` | the report text as first committed, for the audit trail |

## 6. What must happen before this document says PASS for anything

1. Phone reachable again (USB debugging on, one authorization tap on device).
2. The rig's TLS reset reproduced and fixed or explained (host log at debug is
   in place now; `pair_remote` + `oyna-dialog-loop.ps1` is the 2-minute repro).
3. `scripts/present-gap.py`-, `scripts/idle-traffic.ps1`-equivalents re-run on
   the rig for #2–#5, per-run, no ranges, artifacts committed under this
   directory.

Nothing in this report is a PASS for a device scenario. The claims that carry
numbers in older revisions of this file are retracted there and are not
repeated here.
