# 11 — Windows virtual display (IddCx) matching the viewer

Decision G14 (match the viewer's size, refresh and HDR). Phase 2 D10 kept this
off the critical path pending signing. Spike G-S7 gates everything here.

**Building (2026-11-07).** The owner is obtaining an EV code-signing
certificate, so the driver is being written now and tested against test signing.
M1 is in progress: the driver, its INF and its package build and validate on the
rig. M0 (G-S7) stays parked until the certificate is in hand, because it is the
install-and-observe spike.

## Goal

The PC can create a display that exactly matches the viewer — e.g. 2732×2048 at
120 Hz HDR for an iPad Pro, 2560×1440 at 240 Hz for a gaming monitor — so games
render at the viewer's size and rate even on a headless PC or one whose own
monitor is 60 Hz.

**User-visible outcome:** in game mode a "Match this screen" option makes the PC
use a display shaped like the viewer; when the session ends, the PC's displays
return to how they were.

**Non-goals:** extend-desktop as a second monitor (roadmap "later" list);
multiple virtual displays per session.

## Current state (verified)

- No IddCx driver anywhere in the repo. Phase 2 verification has no IddCx
  record. EV certificate / attestation status: **unknown — owner to confirm**
  (design checklist).
- Host captures the selected physical output only; the README notes it does not
  switch the Windows display mode.

## Design

### Driver (`windows-driver/oyna-idd/`, C++, UMDF IddCx 1.10)

- Based on Microsoft's IddCx sample; one adapter, up to one monitor per active
  game session.
- Control from the host over a driver interface (`DeviceIoControl` on the
  adapter's device interface, ACL'd to the user's session and Administrators):
  `ADD_MONITOR {width, height, refresh_mhz list, hdr bool, edid serial}`,
  `UPDATE_MODES`, `REMOVE_MONITOR`.
- Modes: the viewer's native mode first, plus 1080p/1440p fallbacks at the same
  refresh; refresh up to 240 Hz; HDR via IddCx 1.10 FP16 / `IDDCX_ADAPTER_FLAGS_CAN_PROCESS_FP16`
  and HDR10 metadata where supported (G-S7 confirms on Windows 11 builds on the rig).
- The driver does **not** deliver frames to us: Desktop Duplication / WGC
  capture the virtual output like any other (simplest, and keeps the existing
  zero-copy capture → NVENC path). The swap-chain processor in the driver just
  releases buffers.
- Signed with the EV certificate and Microsoft attestation; packaged with the
  app and installed on first use with one UAC prompt (same pattern as ViGEmBus,
  plan 04).

### Host behaviour

- Game mode + viewer capability `display` (plan 08) + person enabled "Match
  this screen" → add the monitor, wait for the OS to activate it, select it as
  the capture output, optionally make it primary and turn off the physical
  outputs for the session (`SetDisplayConfig` with saved topology), restore on
  end — including after a crash (topology saved to disk, restored at next
  start).
- Window moved to another screen on the viewer → `UPDATE_MODES`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M0 | G-S7: signing in hand; sample driver installs; HDR + 240 Hz modes visible | — | spike record |
| M1 | Driver with control IOCTLs | driver unit tests where possible; HLK basic display tests | add/remove 50× without leaks (Driver Verifier on) |
| M2 | Host integration: add, select, capture, remove | host tests with a fake driver interface | game runs at 120/240 Hz on a PC with a 60 Hz monitor |
| M3 | Topology save/restore, crash recovery | unit tests on the topology store | kill the host mid-session: next start restores displays |
| M4 | HDR virtual monitor | — | plan 10 checks on the virtual output |
| M5 | Packaging and install prompt | install-state tests | clean PC: prompt → install → match works |

## Failure and recovery

- Driver missing or unsigned build → option hidden, physical monitor used; the
  session says why fps/HDR are limited.
- `SetDisplayConfig` fails → leave topology unchanged, capture the virtual
  display as a secondary output.
