# 19 — Releases, update channels and rollback

Owner decisions (2026-10-31): two channels (stable and beta), the previous
version kept for one-click and automatic rollback, and visible versions with a
warning outside the 12-month compatibility window. Mac auto-update is decided
at the end of the phase (manual downloads until then).
Related: plan 13 rule 9 (signed builds and updates), plan 08 (manual checks
before release), `docs/packaging.md`.

## Goal

Updating never strands a device: a bad build can be undone in one click or by
itself, beta builds run on the rig first, and either side can tell when the
other is too old.

**Non-goals:** store submissions; updating other devices remotely (vision,
later); the Mac updater choice (end of phase).

## Current state (verified)

`.github/workflows/release.yml` builds Tauri installers; Windows builds are
unsigned (`docs/packaging.md`); there is no updater, no channel, no version
exchange beyond the OPV1 hello `version` field and capabilities `version: 1`.

## Design

### Versions

- One version for every app and host in a release (`workspace.package.version`),
  plus a **protocol level** (integer, raised when a capability is added) and the
  **release date**, all embedded at build time.
- The capabilities JSON gains `"app": {"version": "...", "protocol": N,
  "released": "YYYY-MM-DD"}` (sent over the encrypted session only). The viewer
  sends the same in a control message after the hello ack.
- Each side shows the other's version in device details. If the two release
  dates are more than 12 months apart, both show "Mac mini is running an old
  version. Update it to keep everything working." (vision compatibility
  promise); nothing is blocked.
- Policy: a capability, once released, is not removed within 12 months.

### Channels (Windows, Velopack)

- Velopack channels `stable` and `beta`; the rig runs `beta`. Settings shows
  the channel; switching to `stable` waits for the next stable version (no
  forced downgrade).
- Release feed over HTTPS; every package signed (plan 13 rule 9) and verified
  before install.

### Rollback

- The updater keeps the **previous full package** locally (one version back).
- **One click:** Settings → "Go back to <previous version>" reinstalls it
  (Velopack downgrade allowed only to that kept, signed package).
- **Automatic:** the app writes a launch marker and clears it once healthy (tray
  icon shown and the core opened its device store). If two consecutive launches
  of a freshly updated version fail to become healthy within 30 s, the next
  start rolls back automatically and says so; that version is skipped until a
  newer one appears.
- Device identity, trust store and settings are versioned files; an update
  never rewrites them in a way the previous version cannot read (migrations
  are additive within the 12-month window), so rollback keeps pairings.

### Mac (until an updater is chosen)

Signed, notarized `.app` downloads; the menu-bar app checks nothing online
(privacy: no calls home). The version and release date are still exchanged,
so the Windows app can tell you when the Mac needs an update.

### Release process

1. Beta build from `main` → rig (`beta` channel) → nightly green for 3 nights.
2. Manual checks from plan 08 (compatibility with the oldest supported version,
   Tauri regression list, accessibility checklist, visual checks).
3. Promote the same signed packages to `stable`; release notes in plain language.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| RL1 | Version, protocol level and release date embedded; `app` object exchanged; device-details display; 12-month warning | Unit: date comparison, display | Old build ↔ new build shows the warning correctly |
| RL2 | Velopack channels `stable`/`beta`, signed feed, signature verification (with plan 13 SEC7) | Updater tests with signed/unsigned/tampered packages | Update from beta N to N+1 on a clean VM |
| RL3 | Keep previous package; one-click rollback; launch-health marker and automatic rollback | Unit: health marker state machine; skip list | Ship a deliberately broken beta to a VM: automatic rollback on the third start |
| RL4 | Additive-only data migrations with a test that the previous version reads files written by the new one | Round-trip test across two builds | Roll back after pairing a new device: pairing still there |

## File map

New: `crates/core/src/version.rs` (or a small `crates/buildinfo`);
`windows-app/OrchardPane.WinUI/Updates/{UpdateService.cs, RollbackGuard.cs}`;
`scripts/release/{build-beta.ps1, promote-stable.ps1}`; `docs/releasing.md`.

Modified: `crates/host/src/capabilities.rs` (`app` object); `crates/viewer`
(version control message); `docs/packaging.md`.

## Compatibility and rollback

The `app` object is an extra capabilities key; older peers ignore it and are
shown as "version unknown". Rollback is the feature itself.
