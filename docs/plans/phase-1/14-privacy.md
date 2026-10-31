# 14 — Privacy

Owner decisions (2026-10-31): anonymous, rotating advertising; ask before
syncing clipboard items marked sensitive; private, capped, minimal logs;
delete the stale saved passwords and add "Forget everything"; redact rig data
going forward, redact the committed rig logs now, and scrub before the
repository goes public.
Related: plan 13 (security; rule 8 "logs carry no secrets"), vision
"Nothing leaves the device unless the user taps Send report".

## Principles

1. **Strangers on the network learn nothing personal.** No names, no
   permanent identifiers, nothing that links a device across days.
2. **Data stays on the device.** No telemetry, no accounts, no cloud; reports
   leave only when the person sends one (a later feature).
3. **Keep the minimum, for the minimum time,** in owner-only locations.
4. **The person can see and erase what is stored.**

## Current state (verified)

| Area | Today | Problem |
|---|---|---|
| mDNS advertising | `crates/bonjour-discovery/src/advertiser.rs` puts `name` (device name, e.g. "abdullahs-mac-mini"), a permanent `uuid`, `os`, `ver`, `codec`, `fps` in TXT records; the Swift host's `Advertiser.swift` advertises the Mac's name | Anyone on school/café Wi-Fi can see who owns the machine and track it over time |
| Planned TXT (plan 02) | `mid` = hash of `IOPlatformUUID` | A permanent machine identifier |
| Tauri log | `src-tauri/src/app_log.rs` appends to `/tmp/orchard-app.log` (macOS) or the temp dir, no size limit | Readable by other local users on macOS; grows forever |
| Swift / Android logs | stdout / `Log.i` with peer IPs and device names (`CoreListener.swift`, `Server.swift`, `MainActivity.kt`) | Addresses and names in plain logs |
| Saved peers | `src-tauri/src/storage.rs`: `saved_username`, keyring passwords (`save_keyring_password`) from the removed VNC-era flow | Stale credentials in the OS keychain |
| Clipboard | text only, manual in Tauri; plan 06 makes it automatic | Passwords copied from a password manager would cross automatically |
| Debug frames | `save_debug_frame` (Tauri), planned `--dump-frame-on-idle` (07-M0) | Screen contents written to disk |
| Rig data in the repo | `docs/verification/data/*`: LAN addresses and device/owner names | **Redacted on 2026-10-31** (placeholders `MAC_HOST_IP`, `WIN_PC_IP`, `mac-host.local`, `WIN-PC`, `OWNER`); the Markdown verification records and git history still contain them |
| Telemetry | none found (no analytics, crash or remote endpoints in any app) | Keep it that way |

## Design

### A. Anonymous, rotating advertising (resolvable by your own devices)

- The service instance name and TXT `name` become a neutral label:
  platform word + 4-character code, e.g. "Mac · 7F2K". The code is shown on
  the host's menu-bar/banner so a one-off visitor can pick the right machine.
- The permanent `uuid` is removed. Instead each device has a random 32-byte
  **advertising key**, stored with its identity, and advertises
  `rid` = first 8 bytes of HMAC-SHA256(advertising key, current UTC day),
  which changes every day and looks random to strangers. The label's 4-character
  code is derived from the same value, so it also rotates.
- Trusted devices receive the advertising key over the mutually authenticated
  session (new OPV1 type **29 `ADV_KEY`**, capability `advKey`, sent after the
  trust records) and store it with the trusted device. A viewer resolves a
  `rid` by computing today's and yesterday's values for each trusted device:
  it shows the real name and status before connecting, like Bluetooth's
  resolvable private addresses.
- The login-window helper (plan 02) shares the Mac's advertising key (copied by
  the privileged installer), so both resolve to the same Mac; this **replaces
  the permanent `mid` TXT key** of plan 02. `role` and `state` stay (they say
  nothing about the owner).
- `os`, `codec`, `fps`, `ver` TXT keys are dropped from the advertisement; the
  viewer learns them after the handshake (capabilities JSON). TXT keeps only
  `rid`, `role`, `state`, and a protocol version range.
- Honest limit: the computer's own network host name (macOS Local Hostname,
  Windows computer name) is published by the operating system, not by us. The
  setup flow shows it if it contains a personal name and explains how to change
  it in System Settings / Windows Settings; it never changes it.

### B. Clipboard items marked sensitive: ask each time

- Detection: Windows marks password-manager items with the
  `ExcludeClipboardContentFromMonitorProcessing` format and/or
  `CanIncludeInClipboardHistory` = 0; macOS with
  `org.nspasteboard.ConcealedType` (and `TransientType`).
- Windows → Mac: when a marked item would sync, the WinUI session pill shows a
  small prompt "Send copied password to Mac mini?" (Send / Don't send, no answer
  in 10 s = don't send). Unmarked text syncs as in plan 06.
- Mac → Windows: the host marks the OPV1 type 14 packet with header flag
  `0x01 SENSITIVE` (capability `clipboardSensitive`; hosts never send marked
  items to viewers without it). The viewer asks "Paste the Mac's copied
  password here?" before writing it, and writes it with the exclusion formats
  so it stays out of Windows clipboard history and cloud sync.
- Prompts appear on the viewer in both directions, so a headless Mac never needs one.

### C. Logs: private, capped, minimal

- Every app logs through `tracing` (Rust), `os.Logger` (Swift) or the Android
  logger into the user's private app-data folder with owner-only permissions
  (0600 files, 0700 directory; Windows: per-user `%LOCALAPPDATA%` ACLs). The
  Tauri log moves out of `/tmp`.
- Rolling files capped at **10 MB total and 7 days**.
- Default level records no IP addresses, device names, file names, clipboard
  content, key events or codes: addresses and names appear as short salted
  hashes (`peer#3f9a`), stable within one log file only.
- "Detailed logs" switch for troubleshooting (adds addresses and names, never
  secrets or content) turns itself off after 24 hours and says so.
- Input is never logged outside `--mock-stream` debug runs; login-window input
  is never logged in any mode.
- Nothing is uploaded. A later "Send report" feature will show the exact file
  before sending.

### D. Stored data and "Forget everything"

- On upgrade, the Tauri app deletes every keyring entry under its service name
  and the `saved_username` fields (VNC-era credentials no flow uses any more).
- Every app (Mac menu-bar app, WinUI, Tauri, Android, iOS) gets **Forget
  everything on this device**: identity and its sealed wrapping key, trust
  store, advertising key, logs, settings, saved peers, partial file transfers,
  debug dumps. Requires the platform unlock; then the app returns to first run.
  On the Mac it also removes the login-window helper's identity through the
  privileged daemon (one admin prompt). It revokes nothing on other devices
  (they keep a stale entry until the person revokes it there); the prompt says so.
- A small "What's stored" page lists each item, its size and location.

### E. Screen content on disk

- `save_debug_frame`, `--dump-frame-on-idle` and nightly sharpness captures
  are debug-only (flag or debug build), write into the private app folder, and
  are deleted at the end of the run. Rig measurements use only the synthetic
  workload page (`scripts/text-sharpness/workload.html`), so stored captures
  never contain personal content.

### F. Rig data in the repository

- **Going forward:** `scripts/redact-rig-data.py` runs on every rig/nightly
  output before it is written under `docs/verification/data/`: LAN addresses →
  `MAC_HOST_IP`/`WIN_PC_IP`/`PHONE_IP`…, device and host names → role names,
  no codes, keys or tokens (fails the run if one is detected).
- **Done now:** the 18 committed files in `docs/verification/data/` were
  redacted on 2026-10-31.
- **Before going public:** redact the Markdown verification records too, and
  decide whether to rewrite git history (owner decision at that time; history
  rewriting changes every commit id).

## Wire additions

| Channel | Number | Name | Capability |
|---|---|---|---|
| OPV1 type | 29 | `ADV_KEY` (trusted sessions only) | `advKey` |
| OPV1 type 14 header flag | `0x01` | `SENSITIVE` clipboard item | `clipboardSensitive` |
| mDNS TXT | — | `rid` replaces `uuid`, `name`, `os`, `codec`, `fps`, `ver` and the planned `mid` | — |

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| PR1 | Logging: private location, rolling 10 MB / 7 days, default redaction with per-file salted hashes, Detailed-logs switch with 24 h expiry (Rust `tracing` layer in a shared crate, Swift and Kotlin equivalents) | Unit: redaction of addresses/names/paths; rotation; expiry | Logs after a session contain no address or name at default level |
| PR2 | Advertising key in `crates/core` identity; `rid` derivation; neutral label; `ADV_KEY` (29) exchange; viewer resolution; TXT trimmed in `crates/bonjour-discovery` and the hosts | Unit: rotation at day boundary, resolution with yesterday's value, strangers cannot link two days (statistical test) | Viewer shows real names for trusted hosts; a stranger's scan shows only "Mac · 7F2K" |
| PR3 | Sensitive clipboard: detection on both OSes, viewer prompts, `SENSITIVE` flag, exclusion formats on write | Unit: format detection, timeout = don't send | Copy from a password manager both ways |
| PR4 | Stale credential cleanup in Tauri (bug-fix class change); "Forget everything" + "What's stored" in each app | Unit: every stored item removed; first-run state after | Forget on each device, then re-pair |
| PR5 | Debug-dump rules (E) and `scripts/redact-rig-data.py` in the nightly job | Unit: redactor on fixtures with addresses, names, codes | First nightly report contains placeholders only |
| PR6 | Pre-public checklist: redact Markdown records; history decision | Doc review | n/a |

## File map

New: `crates/core/src/advertising.rs`; `crates/log` (`orchardpane-log`, shared
`tracing` setup with redaction and rotation); `scripts/redact-rig-data.py`;
`macos-host/App/Sources/HostApp/{ForgetEverything.swift, WhatsStored.swift}`;
`windows-app/.../Views/{ForgetEverything, WhatsStored}.xaml(.cs)`.

Modified: `crates/bonjour-discovery/src/{advertiser.rs, lib.rs}`; `crates/protocol`
(type 29, clipboard flag); `crates/host`, `crates/viewer` (clipboard prompts,
`ADV_KEY`); `src-tauri/src/{app_log.rs, storage.rs}`; plan 02 (`mid` replaced
by `rid`); Android/iOS settings screens (PR4); `docs/verification/data/*`
(redacted 2026-10-31).

## Compatibility and rollback

Older viewers that browse by `name`/`uuid` see the neutral label and can still
connect (the handshake identifies the device), but cannot show the real name
before connecting. `ADV_KEY` and the clipboard flag are capability-gated.
Rollback for advertising: none planned (privacy by default).

## Open questions / decisions for the user

None; all decided on 2026-10-31. The git-history rewrite is decided before the
repository goes public.
