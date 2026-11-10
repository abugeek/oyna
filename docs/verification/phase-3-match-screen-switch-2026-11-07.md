# The "Match this screen" switch in the WinUI shell

2026-11-07. Phase 3, plan 11, milestone 11-M2.

The persistent setting, the card that explains it, and the first-time-only
confirmation. ABI 11 carries the preference to the host.

## What was built

**The contract is a preference, not a mode.** `match_screen` is `0` off, `1`
match whatever the viewer's screen turns out to be, `2` never touched. The mode
itself comes from the viewer, which is the only side that knows its own screen.
`HostArgs.match_screen` is therefore a `MatchScreenRequest` with `Off`, `Viewer`
and `Mode(mode)`: the CLI keeps its explicit `--match-screen 2732x2048@120` and
gains `--match-viewer`, and the shell sends `Viewer`.

**The switch asks before it takes effect, not after.** Turning it on shows the
sheet; declining puts the switch back rather than leaving it on and doing
nothing. That is "told before it happens" and "asked once" in the same gesture,
and it happens where the person already is rather than at the moment a session
starts.

**The card says why it cannot be used.** `oyna_virtual_display_available` is new:
when the driver is missing the switch is disabled and the card says so, which is
the plan's failure mode — the option is hidden rather than offered and failing.

**One settings file, both sides.** `%LOCALAPPDATA%\OynaData\match_screen.json` is
written by the shell and read by the host, so the setting and the confirmation
cannot disagree. A damaged file is the default, not a shell that will not start.

**The per-session override is in the "This PC" panel**, where sharing is turned
on, rather than next to Desk/Game/Auto — that switch is in the *viewer's*
`SessionWindow` and matching is a *host* decision, so the sharing panel is where
it belongs.

It is a choice for the next session rather than a live switch, because the host
reads it when sharing starts. So it is enabled while sharing is off and shows
what is in use while sharing is on, and it is cleared when sharing stops — which
is what "per session" means, and why the card says "for the next session" rather
than just "on".

## Verification

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean, Mac and rig |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean, Mac and rig |
| `cargo test --workspace --exclude oyna-tauri` | **1179** on Mac, **1091** on rig, 0 failures |
| `dotnet build` (WinUI) | 0 warnings, 0 errors |
| The app launches and the Settings page renders | see below |

The card was checked by launching the built app in session 1 through a scheduled
task, clicking through to Settings, and reading the screen:

![The Settings card, with the switch disabled because the driver is missing](data/phase-3-match-screen-2026-11-07/settings-card.png)

It reads "Match the viewer's screen — Not available yet. This needs the Oyna
virtual display driver, which isn't installed on this PC.", with the switch
greyed out. That is the failure mode working end to end on the real machine.

The "This PC" page was checked the same way, and the per-session card is
correctly **absent** — the same rule, applied to the panel rather than the
switch:

![The This PC page, with the per-session card hidden because the driver is missing](data/phase-3-match-screen-2026-11-07/this-pc-panel.png)

## Two bugs the checks caught

**The shell refused to start.** Bumping the Rust ABI to 11 without the shell's
`AbiVersionExpected` makes the app show "Oyna.WinUI expects oyna_win_ffi ABI 10,
but the DLL beside it reports 11" and exit. The app's own check is what caught
it, and it only appears when the app is actually launched — the build is happy
either way.

**The header-layout test caught the struct change**, which is what it is for:
`OynaHostConfig` grew from 32 to 40 bytes, and the test pins every offset.

## What is owed

- **The switch does nothing yet.** `MatchScreenRequest::Viewer` is stored and
  logged, but the host cannot act on it: the engine does not report the viewer's
  display capability, so there is no mode to match. Plan 08's
  `CONTROL_SET_DISPLAY` is decoded in `oyna-protocol` but not handled by the
  engine. That is the next increment, and it needs three pieces:
  1. `TopologyGuard` and `MatchedSession` own their config and store, so a
     session can be returned from a selector rather than borrowing.
  2. `Backends` gains a display selector the engine asks per session, with the
     viewer's capability.
  3. The engine handles `CONTROL_SET_DISPLAY` and reports it.
- **The whole thing on a real driver.** The driver cannot be installed while
  Secure Boot is on; the owner has chosen to wait for the EV certificate.
