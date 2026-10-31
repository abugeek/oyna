# 17 — Waking a sleeping Mac

Owner decision (2026-10-31): Wake-on-LAN in Phase 1.
Dependencies: 03-M6 (WinUI device list), 09-M5 (Rust Mac host), 01-A4
(onboarding), 14-PR2 (advertising), 02 privileged daemon (energy settings fix).

## Goal

Clicking a sleeping Mac in the Windows app wakes it and connects, with honest
progress ("Waking Mac mini…"), instead of "not reachable".

**Non-goals:** waking over the internet (Phase 4); waking a Mac that is shut
down or at FileVault pre-boot (impossible); waking Windows hosts (Phase 2 with
casting).

## Current state (verified)

Nothing in the repo wakes a host; `macos-host/README.md` recommends
`caffeinate -d -i -m` to keep a headless Mac awake.

## Design

### Host (Mac)

- **During sessions:** the engine holds an `IOPMAssertionCreateWithName`
  assertion (`kIOPMAssertPreventUserIdleSystemSleep`, plus display sleep while
  a session is active) and releases it when the last session ends; replaces
  the `caffeinate` advice.
- **Wake details for trusted viewers:** after the handshake, trusted (not
  one-off) viewers receive in the capabilities JSON a `wake` object: the MAC
  address and subnet broadcast address of each interface the host is reachable
  on. Only over the encrypted session; stored only on trusted devices;
  removed by "Forget everything" (plan 14).
- **Energy settings check** in onboarding and the menu: reads `womp` (Wake for
  network access), system sleep and display sleep via IOKit power management
  (read-only). If wake is off, "Allow waking from the network" explains it and
  applies `pmset -a womp 1` through the plan 02 privileged daemon after an
  explicit click (a third, narrow XPC call). Never changed silently.
- **Bonjour Sleep Proxy:** if an Apple TV, HomePod or AirPort on the network
  acts as a sleep proxy, the sleeping Mac's service stays visible and a
  connection wakes it on its own; onboarding mentions it when one is detected.

### Viewer (`crates/viewer`, WinUI)

- A trusted Mac that does not answer (no mDNS `rid`, connect refused or timed
  out) but has stored wake details shows "Asleep · Wake".
- Wake sends the magic packet (6×`FF` + 16× MAC) over UDP to the stored subnet
  broadcast and `255.255.255.255`, ports 9 and 7, three times 100 ms apart,
  then watches mDNS and retries the connection with backoff for up to 30 s,
  showing progress; on success it connects as usual.
- Wired Ethernet wake is reliable; Wi-Fi wake on a Mac mini depends on the
  sleep proxy or the access point: the UI says "Couldn't wake it. Is it on
  Ethernet, or is a home hub available?" after 30 s.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| WK1 | Host power assertion during sessions | Unit: assertion taken/released with session lifecycle | Mac stays awake during a 1 h idle session, sleeps after |
| WK2 | `wake` capability data (trusted only), stored with the trusted device; privacy cleanup | Unit: not sent to one-off sessions; removed by Forget everything | n/a |
| WK3 | Energy settings check + opt-in fix via the privileged daemon | Unit: state mapping; XPC caller check | Turn womp off, fix it from the app |
| WK4 | Viewer: asleep state, magic packet, wake-and-connect progress | Unit: packet format, retry schedule | Mac mini asleep on Ethernet: click → connected; on Wi-Fi with and without a sleep proxy |

## File map

New: `crates/host-macos/src/power.rs`; `crates/viewer/src/wake.rs`;
`macos-host/App/Sources/Privileged/EnergySettings.swift`;
`macos-host/App/Sources/HostApp/EnergySettingsView.swift`.

Modified: `crates/host/src/capabilities.rs` (`wake`); trusted-device storage in
`crates/core` (wake details field); `windows-app/.../DevicesFlyout`.

## Compatibility and rollback

`wake` is an extra capabilities key, ignored by older viewers. Rollback: the
host stops sending it; the viewer then shows "not reachable" as today.
