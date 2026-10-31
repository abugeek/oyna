# 02 — Login-window helper and headless first setup

Decision: D2 in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: spike S2 (run early, on the interim app from 01-A4); M1+ on the
Rust engine (09 M5) and the app on it (01-B1). **Blocks Phase 1** (owner decision). Feeds 08.

## Goal

1. A Mac that has restarted, or whose user has signed out, can still be reached
   from Windows at the login window, so the person can sign in remotely.
2. A Mac mini with no monitor, keyboard or mouse can be set up once from the
   Windows PC through macOS Screen Sharing, after which OrchardPane takes over.

**User-visible outcome:** the Windows app shows "Mac mini — at login window";
connecting shows the login screen; after signing in the session continues with
the user's desktop within a few seconds. A one-page setup guide gets a new Mac
mini from "Screen Sharing on" to "paired and starting at login".

**Non-goals:** FileVault pre-boot unlock (impossible remotely); automating
`fdesetup authrestart`; a built-in VNC client; fast user switching between two
signed-in users; enabling Screen Sharing remotely; MDM/PPPC profiles.

## Current state (verified)

- No launchd plist, `SMAppService`, LoginWindow agent or root helper anywhere
  in the repo.
- Headless pieces that exist: Phase 0 typed pairing (`--pair-typed`) for a
  first pairing read off the Mac's screen; headless approvals
  (`ApprovalRelay.swift`, `TYPE_APPROVAL_REQUEST`/`TYPE_APPROVAL`); the
  mode-0600 `wrapping.key` fallback when no Keychain is available.
- `macos-host/README.md` recommends `caffeinate -d -i -m` to keep a headless
  display awake.
- No RFB client exists in this tree. The Tauri app's `Info.plist` lists
  `_rfb._tcp` in `NSBonjourServices` only.

## Design

### Spike S2 (go/no-go, 2 days)

On the Mac mini (macOS 27.2, M4), with the app signed by a stable Apple
Development identity and granted Screen Recording + Accessibility in the user session:

1. Install `/Library/LaunchAgents/dev.orchardpane.hostapp.loginwindow.plist`:
   `Program` = `/Applications/OrchardPane Host.app/Contents/MacOS/OrchardPane Host`,
   `ProgramArguments` = `[..., "--login-window"]`,
   `LimitLoadToSessionType` = `LoginWindow`, `RunAtLoad` = true, `KeepAlive` = true.
2. Sign out. Check that the process runs (as root, `loginwindow` session),
   `SCShareableContent` lists the display, a 5 s `--selftest`-equivalent
   encodes non-black frames, and `CGEventPost` moves the pointer on the login screen.
3. Sign in. Check the agent is terminated and the user-session app starts.
4. Repeat after a reboot with FileVault **off** and with FileVault **on**
   (expect: nothing until pre-boot unlock).
5. Lock screen while signed in: does the user-session host capture and inject?

Pass = 2 and 3 work. Record in `docs/verification/phase-1-spike-login-window.md`.
If 2 fails because of TCC, retry with a separate helper binary that is granted
explicitly during setup; if that fails too, follow the escalation ladder below.

### Components (if S2 passes)

- **Privilege separation (owner decision, plan 13 rule 6):** the login-window
  helper is two processes: a root media process (capture, encode, input
  injection, no sockets) and an unprivileged, sandboxed network process (TLS,
  trust, protocol, permissions) linked by a socketpair and a shared-memory
  frame ring.
- **Login-window mode** of the app binary (`--login-window`), which links the
  Rust engine (plan 09) like the menu-bar app: no `MenuBarExtra`,
  no local prompts; `HostPrompter` implementation that refuses local prompts and
  routes one-off requests to `ApprovalRelay` (headless approvals). Listens on
  **5902**, advertises `_orchardpane._tcp` with TXT `role=loginwindow` and the Mac's rotating `rid`
  (plan 14: the helper shares the Mac's advertising key, so trusted viewers
  resolve both to the same Mac).
- **Same-Mac grouping:** by the shared advertising key (`rid`, plan 14), not a
  permanent machine id.
- **Helper identity:** its own `CoreDevice` in
  `/Library/Application Support/OrchardPane/loginwindow/` (root, 0700), sealed
  with the existing file wrapping key fallback (no user Keychain at the login window).
- **Privileged installer daemon** `dev.orchardpane.hostapp.privileged`
  (`Contents/MacOS/orchardpane-privileged`, registered with
  `SMAppService.daemon(plistName:)`, `MachServices` for XPC, launched on demand).
  A fixed list of narrow calls (complete list, plan 13 rule 6):
  `installLoginWindowAgent(hostPublicKey, signedIntroductions)`,
  `removeLoginWindowAgent()`, `setAwdlQuiet(on)` (plan 10, opt-in) and
  `enableWakeForNetwork()` (plan 17, opt-in). It validates the caller with
  `SecCodeCheckValidity` against the app's designated requirement (audit token
  of the XPC connection). It writes the plist, creates the helper directory,
  runs `orchardpane-host --device-dir <helper dir> --print-public-key` to create
  the helper identity, and returns the helper public key.
- **Trust bootstrap** (no new crypto): the user-session app adds the helper as
  a paired device with `Core.finishPairing`-equivalent local trust
  (`TrustStore::add_paired` through a new `crates/core` call `add_local_sibling` exposed through `crates/host-ffi`,
  requiring the platform unlock like any pairing), and the helper store gets the
  app's key as paired via the daemon. From then on Phase 0 introductions carry the
  group to the helper and the helper to the group, and revocation spreads normally.
- **Viewer side (WinUI; Tauri gets bug fixes only):** group devices whose `rid` resolves to the same Mac; connect order:
  user host on 5901, then helper on 5902; show "at login window" when only the
  helper answers. After the person signs in, the helper exits, the viewer gets a
  close, shows "Signing in…" with the last frame dimmed, and reconnects to 5901
  with backoff (0.25, 0.5, 1, 2 s, up to 20 s).

### Process model and data flow

```
loginwindow session (root)            Aqua session (user)
  launchd ─► OrchardPane Host --login-window      SMAppService.mainApp ─► OrchardPane Host
             HostEngine on :5902                                  HostEngine on :5901
             identity: /Library/.../loginwindow                    identity: ~/Library/.../device
system domain
  launchd ─► orchardpane-privileged (on demand, XPC) ─ installs/removes the LoginWindow plist
```

### Headless first setup (documented flow, not automated)

1. On the Mac (once, by whoever has physical or SSH access): System Settings >
   General > Sharing > Screen Sharing on, or over SSH
   `sudo launchctl enable system/com.apple.screensharing` and
   `sudo launchctl kickstart -k system/com.apple.screensharing`.
2. On Windows: any VNC viewer (the guide names none, owner decision). It
   explains the two ways to log in: viewers that support Apple's Screen Sharing
   authentication use the Mac account; others need "VNC viewers may control
   screen with password" turned on. The WinUI app's "Set up a Mac" page lists
   the Mac (found over mDNS), explains this, and offers to copy `vnc://<address>`.
3. In the Screen Sharing session: install the host app, open it, follow
   onboarding (Screen Recording, Accessibility, Local Network), approve the
   Login Items entry, enable "Allow access at the login window" (admin password).
4. Pair: the Windows app pairs by comparison (both codes visible through the
   VNC window) or typed.
5. The app tells the person they can turn Screen Sharing off again.

Setup also explains: FileVault requires typing the password at the Mac after a
power loss or restart; a planned restart can use `sudo fdesetup authrestart`
(documented, not automated); Energy settings "Prevent automatic sleeping when
the display is off" and "Wake for network access".

### Failure and recovery

- Daemon not approved in Login Items → the toggle shows "Approve in Login Items"
  with `SMAppService.openSystemSettingsLoginItems()`.
- Helper cannot capture (TCC) → helper logs, advertises TXT `state=noaccess`;
  viewer shows "The Mac is at the login window, but OrchardPane needs
  permission there" with a link to setup.
- Port 5902 in use → helper logs and exits non-zero; `KeepAlive` throttles retries (10 s).
- Helper identity revoked from the group → it refuses sessions like any host.

### If S2 fails: escalation ladder (Phase 1 waits)

Owner decision: Phase 1 does not close without login-window access. There is no
"stay signed in" fallback. Try, in order, each as its own short spike with a
verification record:

1. Same app binary, LoginWindow LaunchAgent (S2 as written).
2. A separate helper binary (`Contents/Helpers/orchardpane-loginwindow`, its
   own bundle id), run once in the user session during setup so the person
   grants it Screen Recording and Accessibility explicitly.
3. The helper started by the privileged daemon into the `loginwindow` launchd
   domain on demand (`launchctl bootstrap loginwindow/<uid>` equivalent through
   `SMAppService`-registered daemon) instead of a static plist.
4. Capture through a different supported path at the login window (for
   example `CGDisplayStream`/`CGWindowListCreateImage` if ScreenCaptureKit is
   refused there) with the same grants.

Never: MDM/PPPC profiles, disabling SIP, editing the TCC database, unsigned
kernel extensions. If all four fail, stop and bring the findings to the owner
before doing anything else in this plan.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| S2 | Spike as above; verification record | n/a | Steps 1–5 on the Mac mini |
| M1 | `--login-window` mode in the app binary; refuse-local prompter (in `crates/host`); port 5902; TXT `role`, `rid`, `state` | `cargo test -p orchardpane-host-engine` prompter routing; advertiser TXT encoding | Run mode from Terminal as root on 5902, stream from Tauri |
| M2 | `orchardpane-privileged` daemon (XPC, caller check), plist install/remove, helper identity creation; `add_local_sibling` in `crates/core` + `crates/host-ffi` with tests | `cargo test -p orchardpane-core` (sibling add requires unlock, refuses revoked); Swift test for XPC request encoding | Toggle on/off twice; plist present/absent; `launchctl print` |
| M3 | Viewer: `rid` grouping, 5901→5902 fallback, "Signing in…" reconnect (`crates/viewer`, WinUI only; Tauri gets bug fixes only) | `crates/bonjour-discovery` tests for TXT parsing; reconnect backoff unit test | Sign out from Windows, sign back in through the helper; picture back ≤ 5 s after login |
| M4 | "Set up a Mac" guide: `docs/setup-headless-mac.md` + WinUI page (03) + Tauri link | Doc review | A fresh user follows the guide on a wiped Mac mini |
| M5 | FileVault and restart explanations in onboarding; `state=noaccess` UX | Unit: state mapping | Reboot with FileVault on: viewer shows "waiting for the Mac to start" |

## File map

New: the two helper binaries and the sandbox profile listed in plan 13 (SEC5);
`crates/host/src/login_window.rs`, 
`macos-host/App/Sources/HostApp/LoginWindowMode.swift`; `macos-host/App/Sources/Privileged/{main.swift, Installer.swift, CallerCheck.swift}`;
`macos-host/App/Resources/LaunchDaemons/dev.orchardpane.hostapp.privileged.plist`;
`macos-host/App/Resources/LoginWindow/dev.orchardpane.hostapp.loginwindow.plist`;
`macos-host/App/Sources/HostApp/LoginWindowToggle.swift`;
`docs/setup-headless-mac.md`; `docs/verification/phase-1-spike-login-window.md`.

Modified: `crates/host-macos/src/advertiser.rs` (TXT);
`crates/host-macos/src/bin/orchardpane-host.rs` (`--print-public-key`);
`macos-host/App/project.yml` (daemon target, embedded plists);
`crates/core/src/trust/*` and `crates/host-ffi/src/lib.rs` (`add_local_sibling`);
`crates/bonjour-discovery/src/lib.rs` (TXT `rid`/`role`);
`crates/viewer` (fallback/reconnect, WinUI only).

## Test plan

- Unit: as in milestones; `cargo test --workspace --exclude orchardpane-tauri`.
- Integration: helper and user host both running (fast user switching
  simulated by running both on 5901/5902) to check the viewer picks correctly.
- Hardware: sign-out → login window → sign-in loop 10 times; reboot with FileVault off/on.
- Measure: login window to first frame ≤ 1 s once listed; picture back after
  sign-in ≤ 5 s (no roadmap target; recorded in the phase report).

## Compatibility and rollback

Wire unchanged. New mDNS TXT keys are ignored by older viewers (they show the
helper as a second Mac). `add_local_sibling` is additive to the core API; the
trust file format is unchanged (it stores a normal paired device). Rollback:
toggle off (daemon removes the plist), or `sudo rm` the plist (documented).

## Risks

- TCC behaviour at the login window is undocumented → S2 and the escalation
  ladder; Phase 1 waits for it (owner decision).
- `SMAppService.daemon` approval UX is confusing → onboarding screenshots, live status.
- A root process parsing network input increases exposure → the helper runs the
  same hardened code; consider dropping to `nobody` after binding in a later
  phase (open question).

## Open questions / decisions for the user

Decided (2026-10-31): separate helper identity, shown under the same Mac.
Decided (2026-10-31): the guide names no specific VNC viewer.
Decided (2026-10-31): login-window access blocks Phase 1; no "stay signed in"
fallback.
