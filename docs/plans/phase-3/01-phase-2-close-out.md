# 01 — Phase 2 close-out (Milestone 0)

Owner decision G12 (2026-11-07): close Phase 2's open rows before game work.
Source of the gaps: [../../verification/phase-2-windows-android-hardware.md](../../verification/phase-2-windows-android-hardware.md).

## Goal

Every Phase 2 row is either **measured** or **explicitly accepted as out of our
control** with a reason, so Phase 3 starts from known numbers.

**User-visible outcome:** QR pairing works from a screen; the classroom panel's
multi-touch is confirmed; the manual "Use TCP" button and Pause are proven on
the WinUI viewer; video holds up under loss with a moving picture.

**Non-goals:** new Phase 2 features beyond what a row needs (the QR renderer is
the one exception: the row cannot be measured without it).

## Current state (verified 2026-11-07)

| Row | State | Why it is open |
|---|---|---|
| 2b | First frame, warm/pre-connect on the phone — NOT MEASURED | No warm path exists on the phone |
| 6b | Video at 3 % loss — not measured | Desktop was static during the loss run; audio was measured |
| 8b | Multi-touch from the panel — NOT MEASURED | `adb shell input` cannot do two pointers; no root |
| 9b | Manual "Use TCP" button, paused-panel bandwidth, Ctrl+Shift+C recast — NOT MEASURED | WinUI window could not be opened from automation |
| 11 | Scan-to-pair by camera — NOT MEASURED | No app renders a QR |
| — | Recovery after a 1 s Wi-Fi drop | Bound by the OS reconnect time |

## Design

- **Moving-picture loss run (6b):** a looping full-screen test video on the host
  (`scripts/` ships a generated 1440p60 clip with a frame counter and a moving
  pattern) plus `OYNA_DEV_UDP_LOSS_PERCENT` (already on the host). The viewer's
  present-gap log and frame counter OCR give freezes > 200 ms and recovery time.
- **Multi-touch (8b):** an Android instrumented test (`androidTest`) that uses
  `UiAutomation.injectInputEvent` to send a two-pointer pinch and two-finger
  scroll into `RoomPanelActivity`; the host logs the `Touch` events it injects.
  Plus one manual pass with fingers on the panel, recorded on video.
- **WinUI automation (9b):** drive `SessionWindow` with UI Automation (FlaUI from
  a small test project under `windows-app/tests/`), giving buttons
  `AutomationProperties.AutomationId`s. Measure paused bandwidth with the
  existing idle-traffic script.
- **QR (11):** the host's "Allow a new device…" sheet renders the scan-to-pair
  URI ([scan-to-pair.md](../../design/scan-to-pair.md)) as a QR code (WinUI: a
  small QR encoder in Rust behind `oyna-win-ffi`; Mac: `CIQRCodeGenerator`).
- **Warm first frame on the phone (2b):** port the pre-connect warming used by
  desktop viewers ([phase-2-preconnect-encoder-warming.md](../../verification/phase-2-preconnect-encoder-warming.md))
  to Android: open TLS + resume token when the device list shows a trusted host.
- **Wi-Fi drop:** measure the time from network back to first picture and split
  it into OS reconnect (from `ConnectivityManager` / WLAN events) and our part.
  Accept the OS part with numbers; our part must meet ≤ 300 ms.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Test clip + loss run script; run 6b at 3 % and 10 % | script self-test on a recorded log | freezes > 200 ms counted, recovery times recorded |
| M2 | `androidTest` two-pointer injection; manual panel pass | instrumented test passes on the panel | pinch/scroll seen in host log; video of the manual pass |
| M3 | WinUI AutomationIds + FlaUI smoke tests (open session, Use TCP, Pause, recast) | FlaUI tests run in `windows-app/tests` | 9b rows measured on the PC |
| M4 | QR render in the WinUI and Mac pairing sheets | QR round-trip unit test (encode → decode → same URI) | phone camera pairs from the PC screen |
| M5 | Android warm path | unit tests for the warm/cold state machine | 2b ×10 warm first frames |
| M6 | Wi-Fi drop split measurement | — | OS vs Oyna time recorded, Oyna part ≤ 300 ms |
| M7 | Update the Phase 2 record and roadmap status line | — | — |

## Done when

All six rows have numbers or a written, owner-accepted reason, and the roadmap
Phase 2 status no longer says "with gaps".
