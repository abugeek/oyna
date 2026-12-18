# The switch reaches the engine

**Date:** 2026-11-07
**Plan:** [11 — Windows virtual display](../plans/phase-3/11-windows-virtual-display.md), 11-M2 / 11-M3
**Commits:** `0ff4ece0`, `47414aa9`, `7368fcea`

The WinUI switch, the confirmation sheet and the per-session override were
already there, but `MatchScreenRequest::Viewer` returned early: the switch
remembered a preference and changed nothing. This is the engine half.

## What was in the way

Two things, and neither was the display code.

**The guard borrowed.** `TopologyGuard<'a, C>` held `&'a C` and
`&'a TopologyStore`, so a matched session could not outlive the scope that
built it. A session that matches has to be created when a viewer connects and
kept until it leaves, which is a different scope entirely.

`TopologyGuard<C>` now owns both, `MatchedSession<D, C>` loses its lifetime,
and `Rc<T>` is a `DisplayConfig` when `T` is, so a caller can still look at the
display it handed over. `TopologyGuard::config()` exposes it for reads that do
not change anything — the wait for the virtual display to appear in the
topology is one.

**The engine had no way to ask.** `Backends` had no hook for "make me a display
shaped like this", so the only place a match could be decided was startup,
before any viewer existed.

## The selector

```rust
pub trait DisplayLease: Send {
    fn monitor(&self) -> usize;
}

pub trait DisplaySelector: Send + Sync {
    fn select(&self, viewer: ViewerScreen) -> Result<Box<dyn DisplayLease>, String>;
}
```

`Backends.display_selector` is `Option<Arc<dyn DisplaySelector>>`. A session
asks it once, before capture starts, and captures whatever monitor the lease
points at. The lease is held for the whole session and puts the machine back
when it drops.

Three properties are deliberate:

- **A host that cannot match must still serve.** A selector that returns an
  error is logged and the session runs on the configured monitor. Matching is
  an improvement, never a precondition.
- **The lease outlives the capture.** `lease` is declared before the capture
  handle, so the capture stops before the display is removed — never a frame
  read from a display that is already gone.
- **A viewer that names no screen is not matched.** `ViewerScreen::from_hello`
  returns `None` for a hello with no size or no rate, and the selector is never
  asked.

## Where the viewer's screen comes from

The hello, not `SET_DISPLAY`.

`SET_DISPLAY` (control 29) is defined in `crates/protocol/src/display.rs` and
carries the screen's `max_hz`, `vrr` and `vrr_min_hz`. It is the right packet
for the frame-rate ladder — plan 08's concern — but it arrives *after* the
connection is established, and the display has to be chosen *before* capture
starts. Waiting for it would mean either a race or a capture restart.

The hello already carries what the topology change needs: the size and rate the
viewer asked to stream at. That is exactly the shape the host has to produce,
and it is the only packet that arrives before capture. So `ViewerScreen` is
built from `hello.width`, `hello.height` and `hello.fps`, and `SET_DISPLAY`
stays for the ladder.

## The Windows side

`MatchedDisplays` implements `DisplaySelector` and runs the same `decide` rules
as the startup path, so the two cannot drift:

| Situation | Result |
|---|---|
| Driver not installed | `LeaveAlone(NoDriver)` — logged, PC's display used |
| Switch off, persistently or per session | `LeaveAlone(SwitchedOff)` |
| PC already at least as fast | `LeaveAlone(AlreadyFastEnough)` |
| Not yet confirmed | refused — a session cannot ask |
| Otherwise | the virtual display is added and isolated |

**A session cannot ask.** The confirmation sheet is a window, and this runs
inside the engine. A host that cannot ask does not blank the screen: an
unconfirmed match is refused with the reason logged, and the viewer is served
on the PC's display. The sheet asks when the switch is turned on, so by the
time a viewer connects the answer is already stored.

**Only one session may match.** A second matched session would isolate its own
display and blank the first one's capture. `MatchedDisplays` holds an
`AtomicBool` claim; the second viewer is served on the PC's display with
"another session is already matching the viewer's screen" logged. The claim is
released *after* the session has restored the topology, not before — releasing
it early would let the next session start matching against a half-restored
machine.

## Tests

Engine (`crates/host/src/tests.rs`), against a fake selector:

- `a_matched_display_is_what_the_session_captures` — the selector is asked for
  `1280x720@60` and the session captures monitor 2, not the configured 0.
- `a_selector_that_cannot_match_falls_back_to_the_configured_display` — the
  session still serves, on monitor 0.
- `a_hello_that_names_no_screen_is_not_matched` — a hello with `fps: 0` never
  reaches the selector, and the session still serves.

Windows host: the existing 68 tests, including the topology guard's and the
matched session's, now against an owned config.

## Verification

| Check | Mac | Rig (`win-pc`) |
|---|---|---|
| `cargo fmt --all -- --check` | clean | — |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean (`--exclude oyna-tauri`) |
| `cargo test --workspace --exclude oyna-tauri` | 1182 passed, 0 failed | 1094 passed, 0 failed |
| `npm run check:ipc` | — | 49 commands checked, table matches |
| `dotnet build windows-app/Oyna.WinUI` | — | 0 warnings, 0 errors |

The Windows code cannot be type-checked on the Mac — `ring`'s C build fails to
cross-compile — so the rig run is the only compile check for
`crates/windows-host`. It is clean.

## What is still owed

- **The whole path on a real driver.** The driver is not installed on the rig
  (Secure Boot is on and the owner is waiting for the EV certificate), so
  `DriverHandle::open()` fails and every session takes the `NoDriver` branch.
  The selector, the claim, the fallback and the drop order are exercised by
  tests; the add-isolate-capture-restore sequence is not.
- **The size half of the capability gate.** `decide` compares refresh rates
  only. A viewer on a 1280×720 phone against a 2560×1440 PC is matched on rate
  and gets a 1280×720 display, which is right, but a viewer asking for a
  *larger* size than the PC can produce is not refused.
- **`SET_DISPLAY` is still unhandled.** The ladder work in plan 08 needs it.
