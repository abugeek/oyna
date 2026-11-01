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
| 1 | `sudo scripts/install-login-window-agent.sh` | plist written, identity created, key printed | not run |
| 2 | Sign out | helper runs as root in the `LoginWindow` session; `/Library/Logs/Oyna/loginwindow.log` shows `login-window mode` | not run |
| 3 | From the PC: is the Mac listed with `role=loginwindow`? | listed | not run |
| 4 | Connect | login screen visible; not black | not run |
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
