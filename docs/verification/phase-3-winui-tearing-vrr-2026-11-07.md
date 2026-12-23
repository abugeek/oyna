# Phase 3 WinUI tearing and VRR: 08-M3

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M3 — "WinUI: tearing/VRR in full screen". The plan's rig check
is "PresentMon shows tearing flips; VRR monitor OSD follows the stream fps",
which needs the rig, a VRR monitor and a person watching the OSD.

## What VRR actually is, and what an app can do about it

Variable refresh rate is not something an application implements. Adaptive sync
is a panel and GPU-driver feature: the panel's refresh follows whatever the app
presents. The app's only job is to stop the desktop compositor from imposing a
fixed cadence, which on Windows means a flip-model swap chain created with
`DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` and presented with
`DXGI_PRESENT_ALLOW_TEARING` at `SyncInterval = 0`. G-Sync and FreeSync then
follow our presents instead of the other way round.

The catch that makes this look broken when it is done wrong: tearing only
engages when the swap chain is the one being scanned out. In a composed window
DWM presents at its own cadence and the panel follows DWM, so the flag does
nothing at all — no error, no tearing, no VRR.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1117 tests, 0 failures (8 of them new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc`, Windows 11, RTX 5070 | clean — this is what compiles the C++ |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 1029 tests, 0 failures |
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj -c Debug -p:Platform=x64` | rig `win-pc` | `Build succeeded. 0 Warning(s) 0 Error(s)` |
| `dotnet test Oyna.WinUI.Tests` | rig `win-pc` | 13 tests, 0 failures |

**Not verified: the plan's rig check.** "PresentMon shows tearing flips; VRR
monitor OSD follows the stream fps" needs a VRR monitor, PresentMon and a person
reading the OSD. The code path is compiled and the decision is tested; what is
owed is the observation.

## What the tests actually pin

`crates/win-presenter/src/tearing.rs`, six new Rust tests. The rule is off the
Windows-only path on purpose, so it runs on a Mac:

| Test | What it proves |
|---|---|
| `game_mode_full_screen_with_the_switch_on_tears` | the one case that should tear |
| `the_person_can_turn_it_off` | the plan's switch is theirs |
| `a_windowed_session_does_not_tear` | DWM would own the cadence and the setting would look broken |
| `desk_mode_keeps_vsync` | a desktop with tearing shears scrolling text |
| `the_persons_choice_is_reported_before_the_window_state` | someone who turned it off is not told to go full screen |
| `every_refusal_has_a_sentence` | the UI always has something to say |

`crates/oyna-win-ffi/src/presenter.rs`, two more: the decision crosses the ABI as
a code, and a null presenter is not a crash.

## What changed

- `crates/win-presenter/src/tearing.rs` (new): `tearing_decision`,
  `tearing_allowed`, `TearingRefusal` with a sentence per refusal.
- `crates/win-presenter/native/OynaNativeVideoWindows.cpp`: the swap chain asks
  `IDXGIFactory5::CheckFeatureSupport(DXGI_FEATURE_PRESENT_ALLOW_TEARING)` before
  setting the flag, `PresentBackBuffer` presents with
  `DXGI_PRESENT_ALLOW_TEARING` when the chain carries it, and a change rebuilds
  the chain on the render thread — the one thread that owns it.
- `crates/win-presenter/src/presenter.rs`: `set_tearing`, `tearing_active`.
- `crates/oyna-win-ffi`: `oyna_presenter_set_tearing`,
  `oyna_presenter_tearing_active`, `oyna_presenter_tearing_decision`, and the
  header. `oyna-win-presenter` moved from a Windows-only dependency to a normal
  one, because the rule has to be testable on a Mac.
- `windows-app/Oyna.WinUI`: full screen (F11 in, Escape out), a `Full screen`
  button, and `ApplyTearing()` which asks the shared rule and tells the
  presenter.

## Three decisions worth keeping

**The presenter reports what happened, not what was asked.** `tearing_active` is
the swap chain's actual state. An adapter or an OS that refuses the flag leaves
it at 0, and the shell says "This display cannot tear" instead of claiming a
feature that is not running.

**Full screen switches surface.** The WinUI shell presents through a
`SwapChainPanel`, which DWM composes — a swap chain handed to it can never be
scanned out directly, so tearing there is a no-op. Full screen therefore uses the
popup overlay, which is the only surface that can tear. The push path holds the
same gate and re-reads the handle every frame, so the swap is safe against the
video callback.

**The flag is fixed at creation, so a change rebuilds the chain.** `set_tearing`
only sets an atomic and a dirty bit; the render thread does the rebuild. One
thread owns the swap chain, always.

## What is left

The rig check, which needs the monitor. And the Tauri viewer: it uses the popup
presenter already, so it can tear today, but nothing calls `set_tearing` from
that shell yet — it has a full-screen toggle and no game-mode state to gate on.
That is a small follow-up, not a redesign.
