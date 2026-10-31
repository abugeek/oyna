# 20 — Sharing the Mac with someone in the room: local input first, privacy curtain

Owner decisions (2026-10-31): local input wins over remote input; an optional
privacy curtain hides the Mac's physical screen during a session.
Dependencies: 09-M3 (Rust Mac input backend), 01-A5 (banner), 05 (virtual
display), 10-M1 (input path), 13 (security), 15 (accessibility).

## Goal

The person at the Mac is never fought over the pointer, and the person
connected from Windows can keep what they do private from the room.

**Non-goals:** curtain at the login window; curtain on the Windows host (Phase 2);
locking the Mac's keyboard for any purpose other than the curtain.

## Current state (verified)

No arbitration: remote events are posted with `CGEventPost` and local
hardware input works at the same time (`Input.swift`); no plan covered it before.

## Design

### A. Telling local input from ours

- Every event the host injects carries a marker in
  `kCGEventSourceUserData` (a per-launch random 64-bit value) and comes from a
  private `CGEventSource`.
- An **event tap** at `kCGHIDEventTap` sees all input; events without our
  marker are local hardware input. A listen-only tap needs the Input
  Monitoring permission; an active tap (needed for the curtain) works with
  Accessibility, which the host already has. Spike **L1** (stage 1) confirms
  which permission each needs on macOS 14 and 27, whether the marker survives,
  and the cost per event; onboarding asks for Input Monitoring only if L1 says so.

### B. Local input wins

- On any local mouse movement, click, scroll or key, the host drops remote
  input for 1 s after the last local event (held remote keys and buttons are
  released first, so nothing sticks).
- The host tells the viewer through OPV1 type **36 `HOST_STATE`**
  (`local_active u8, curtain u8`, capability `hostState`); the session pill
  shows "Someone is using Mac mini" (announced for screen readers) and resumes
  quietly.
- Remote input dropped this way is not queued or replayed.

### C. Privacy curtain (optional, off by default)

- Toggle "Hide Mac's screen" in the session pill (control permission
  required). The host covers every physical display with a borderless black
  window at `CGShieldingWindowLevel()`, showing only the OrchardPane banner
  (who is connected, Stop).
- The curtain windows are **excluded from capture** (`SCContentFilter`
  excluding the host app's windows), so the viewer sees the desktop as usual.
- The curtain windows set `ignoresMouseEvents`, so our injected remote input
  reaches the desktop beneath. **Local input is blocked** by the active event
  tap, which drops hardware events without our marker, except clicks inside
  the banner's Stop button, so the person at the Mac can always end the session.
- Ends automatically when the session ends, the viewer disconnects for more
  than 60 s, or the host app quits or crashes (the windows belong to the host
  process; a crash removes them).
- Honest limits: notifications drawn above the shielding level, and the
  hardware brightness keys, may still show; the banner says "Screen hidden by
  OrchardPane". This is privacy from the room, not a security boundary.
- Accessibility (plan 15): the banner and Stop are reachable by VoiceOver and
  announced when the curtain turns on.

## Wire additions

| Channel | Number | Name | Capability |
|---|---|---|---|
| OPV1 type | 36 | `HOST_STATE` (host → viewer) | `hostState` |
| OPV1 control | 25 | `SET_CURTAIN` (value 0/1; needs `control`) | `hostState` |

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| L1 | Spike: marker in `kCGEventSourceUserData`, listen-only vs active tap permissions, per-event cost | n/a | Record |
| SM1 | Injected-event marker; event tap; local-activity detection; 1 s remote pause with key/button release; `HOST_STATE` | Unit: arbitration state machine with injected clock | Move the Mac's own mouse during a remote drag: remote pauses, nothing sticks |
| SM2 | Curtain windows per display, capture exclusion, active-tap blocking except Stop, auto-end rules, `SET_CURTAIN` | Unit: auto-end rules; Stop rect hit-test | Curtain on: room sees black + banner, viewer sees desktop, local keyboard/mouse blocked, Stop works |

## File map

New: `crates/host-macos/src/{event_tap.rs, curtain.rs}`; `crates/host/src/arbitration.rs`;
`macos-host/App/Sources/HostApp/CurtainBanner.swift`.

Modified: `crates/host-macos/src/{input.rs, capture.rs}`; `crates/protocol`
(type 36, control 25); `crates/viewer`, `windows-app/.../SessionPill`.

## Compatibility and rollback

Capability-gated; older viewers simply never see the state or the toggle.
Local-wins arbitration has no wire dependency and works for every viewer.
