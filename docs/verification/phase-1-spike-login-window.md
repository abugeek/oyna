# Spike S2 — login-window helper (plan 02)

Go/no-go for reaching a Mac while nobody is signed in. **This record is a
template until the steps are run with a person present**: signing out ends the
session the agent runs in.

## Setup (done, scripted)

- `scripts/install-login-window-agent.sh` (root) writes
  `/Library/LaunchAgents/dev.oyna.hostapp.loginwindow.plist` with
  `LimitLoadToSessionType = LoginWindow`, `RunAtLoad`, `KeepAlive`, the
  `--login-window` argument and a root-owned identity directory at
  `/Library/Application Support/Oyna/loginwindow` (0700).
- `Oyna Host --login-window` defaults to port **5902** and refuses local
  prompts (`--require-consent` off); it logs
  `login-window mode: port 5902, identity …` and warns when it is not root or
  when Screen Recording is missing, because **macOS does not show a TCC prompt
  at the login window** — the grant has to exist before sign-out.
- The helper advertises `_oyna._tcp` with TXT `role=loginwindow` so a viewer can
  tell "at login window" from "signed in".
- `--print-public-key --device-dir <dir>` prints the helper's Ed25519 key so
  the user-session app can add it as a paired sibling.

## Steps and what to record

| # | Step | Expected | Recorded |
|---|---|---|---|
| 1 | `sudo scripts/install-login-window-agent.sh` | plist written, identity created, key printed | **run 2026-11-02**: plist valid, identity at `/Library/Application Support/Oyna/loginwindow`, helper key `daf5b580…6e9f90cd`. The in-app `SMAppService.daemon` path fails with EPERM (error 1) on this macOS + Apple Development identity, so the password-based spike installer is the working path. |
| 2 | Sign out | helper runs as root in the `LoginWindow` session; `/Library/Logs/Oyna/loginwindow.log` shows `login-window mode` | **run 2026-11-02**: `login-window mode: port 5902`, advertising `Mac · 0FJT` on `_oyna._tcp`, trusted-device listener on 5902. Log also said `no sibling key to trust (install from the app)` — the daemon normally writes it. |
| 3 | From the PC: is the Mac listed with `role=loginwindow`? | listed | **partially**: the helper advertised, but no viewer connected during the first run. `sibling-host.key` (the app key) and the three ABUPC viewer keys were seeded into the helper store for the second run. |
| 4 | Connect | login screen visible; not black | **attempt 1**: the viewer reached the helper but TLS ended with `AccessDenied` — mutual TLS needs both sides to trust each other, and the viewer only knew the app's key. **Spike deviation for attempt 2:** the helper runs with a copy of the app's `identity.sealed`/`trust.sealed`/`wrapping.key`, so the already-paired viewer accepts it. The shipping design keeps a separate helper identity bootstrapped by the daemon. |
| 5 | Type the password from the PC | desktop appears; helper exits; viewer reconnects to 5901 | not run |
| 6 | Restart with FileVault **off** | same as 2–5 | not run |
| 7 | Restart with FileVault **on** | nothing until pre-boot unlock (documented limit) | not run |
| 8 | Lock the signed-in screen | user-session host captures and injects on the lock screen (TCC dependent) | not run |

## Known risks (from the plan)

- **TCC at the login window.** If step 4 is black, the escalation ladder in
  plan 02 applies: grant the helper explicitly during setup, then a separate
  helper binary, then stop and report.
- **Privilege split not built yet.** The plan wants a root media process and an
  unprivileged network process joined by a socketpair. This spike runs the
  helper as one root process serving TLS, which the plan forbids for shipping;
  it is acceptable for a go/no-go on capture and input only.
- **Same-Mac grouping** currently uses the advertised name, not the plan 14
  rotating `rid`.
