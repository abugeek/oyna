# Spike S2 — login-window helper (plan 02)

Go/no-go for reaching a Mac while nobody is signed in. **Result: PASS on capture
and input (2026-11-02).** A Windows viewer connected to the helper at the login
screen, saw the login window, and moved the pointer and typed through it. The
helper exited when the person signed in and the user-session host came back on
5901.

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
| 3 | From the PC: is the Mac listed with `role=loginwindow`? | listed | **pass**: the helper advertised `Mac · 1Q0R` with `role=loginwindow` and the WinUI viewer listed it as "at the login screen". |
| 4 | Connect | login screen visible; not black | **pass**: the login screen rendered and stayed live (60 fps peaks, keyframes). Attempt 1 failed with `AccessDenied` because mutual TLS needs both sides to trust each other and the viewer only knew the app key. **Spike deviation:** the helper runs with a copy of the app's `identity.sealed`/`trust.sealed`/`wrapping.key`, so the already-paired viewer accepts it. The shipping design keeps a separate helper identity bootstrapped by the daemon. |
| 5 | Type the password from the PC | desktop appears; helper exits; viewer reconnects to 5901 | **capture and input pass; handoff is manual.** Input did nothing until the helper carried the `__CGPreLoginApp` Mach-O section (see below); after that the log showed `input: posted key down=… secure=true` and the owner moved the pointer and typed at the login screen from Windows. The helper exits at sign-in and the app starts on 5901 (`starting host on port 5901`), but the viewer's automatic resume keeps retrying 5902 for 30 s and then closes, so the person reconnects to the 5901 entry. |
| 6 | Restart with FileVault **off** | same as 2–5 | not run |
| 7 | Restart with FileVault **on** | nothing until pre-boot unlock (documented limit) | not run |
| 8 | Lock the signed-in screen | user-session host captures and injects on the lock screen (TCC dependent) | not run |

## What made input work

`CGEventPost` from a `LoginWindow` LaunchAgent is refused/blocked by macOS
unless the binary declares itself a pre-login app. The marker is a Mach-O
section that Apple's `IOHIDFamily` sample and OSXvnc use:

```
-sectcreate __CGPreLoginApp __cgpreloginapp /dev/null
```

It is set on the `oyna-host` executable target in `macos-host/Package.swift`
(`-Xlinker` form for SwiftPM). Before it, the log showed the helper receiving
every event (`input: mouse arrived`, `input: key arrived`) and then no
`posted` line at all — the first CoreGraphics post never returned, and the
input queue filled. After it, `input: posting …` and `input: posted …` pair up
on every event and the login screen accepts input.

`--log-input` exists for this diagnosis. It never logs key content, only that
an event arrived and whether it was posted: the login window may be typing a
password while it is on.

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
