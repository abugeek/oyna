# Auto-relative from the host's cursor state: 07-M6

**Date:** 2026-11-07
**Plan:** [07 — pointer lock](../plans/phase-3/07-pointer-lock.md), 07-M6
**Commits:** `5454317a`, `7c1e0e65`

The plan's rule: "the host reports when the game hides the cursor and clips it
(`GetCursorInfo` hidden + `GetClipCursor` smaller than the screen) via the
existing `Cursor` update's visibility bit; in game mode the viewer then locks on
the next click, and unlocks when the host cursor reappears."

`CursorUpdate` existed in the protocol with a `visible` bit and **nothing sent
it**. Same shape of gap as `SET_DISPLAY` was.

## The signal

Both conditions, not either:

| Hidden | Confined | Captured | What it is |
|---|---|---|---|
| no | no | no | an ordinary desktop |
| yes | no | no | a full-screen video |
| no | yes | no | a window edge |
| yes | yes | **yes** | a game that took the mouse for aiming |

A hidden cursor on its own is a video player; a confined cursor on its own is a
window edge. Only both together mean a game has the mouse, which is why
`cursor_captured(visible, clipped)` is `!visible && clipped` and not `||`.

## The protocol

`CursorUpdate` gains a `clipped` bit and a packet type. Type **26** was the free
slot between `FileDone` (25) and `CursorShape` (27), which is the right family:
the local-cursor messages.

The struct has never been on the wire, so the payload grew from 10 to 11 bytes
rather than being worked around. `CursorUpdate::captured()` applies the same rule
the host does, so the two cannot disagree.

## The host

`WindowsCursor` makes two calls, no COM and no allocation:

- `GetCursorInfo` for `CURSOR_SHOWING`.
- `GetClipCursor` for the confinement rectangle, compared against
  `SM_*VIRTUALSCREEN`.

Either call failing is `None`, not "not captured": a host that cannot tell must
not lock the viewer's pointer on a guess.

The session polls at 10 Hz on its own `select!` arm and sends only when the
answer changes, so a static desktop costs nothing. The arm is separate from the
packet path because the state has to reach the viewer even when the viewer is
sending nothing.

`Backends.cursor` is `Option<Arc<dyn CursorSource>>`, and the host advertises
`cursor` only when it has one — a viewer must not wait for a `cursorUpdate` that
will never come.

## The viewer

`SessionHandle::cursor_captured()` is the current state, and
`on_cursor_captured(bool)` is the change callback. The rule all four shells share
lives in `oyna_viewer::auto_relative`:

```rust
pub const fn auto_relative(captured: bool, mode: SessionMode, manual: Option<bool>) -> bool
```

- A manual toggle always wins. A person who turned relative mouse on wants it on,
  and one who turned it off does not want a game to turn it back on.
- Otherwise the pointer locks only in game mode, and only while the game has the
  mouse. Desk mode never locks on its own: the person is pointing at windows, and
  a locked pointer there is a bug.

## The WinUI shell

The shell never re-implements the rule: `oyna_auto_relative(captured, mode,
manual)` (ABI 12) calls `oyna_viewer::auto_relative`, so what a person sees and
what the tests pin cannot drift apart.

- `oyna_session_cursor_captured` (ABI 12) is read once after `STREAMING` and the
  `on_cursor_captured` callback (ABI 12) carries the later changes. The callback
  only fires on a change, so a game that took the mouse before the shell started
  listening would otherwise be missed.
- `_manualRelativeOverride` is `null` for "the rule decides", `true` after "Lock
  mouse", and `false` after a release (the button or Ctrl+Alt). It is cleared on
  a mode change and when the session ends, so a choice made for a game does not
  outlive it.
- A lock is only taken while the window is active. The capture is dropped when
  the foreground is lost anyway (`RawMouseInput`), and taking the cursor back
  from a window the person is not using would be worse than waiting; the next
  activation or click locks again.
- A host without the `cursor` capability never reports, so its click-to-lock
  game-mode behaviour survives. The getter cannot tell "not captured" from
  "cannot report", so only a `1` answer counts as proof that the host reports.
- A failed capture (the window could not clip the cursor) hands the decision
  back to the rule, rather than leaving a switch that claims a state the window
  is not in.

`windows-app/Oyna.WinUI.Tests` cannot reference the WinExe, so the shell's state
machine is covered by the Rust tests on the rule and by the build; the UI walk is
the rig check below.

## Tests

`crates/protocol/src/input_udp.rs`, three:

| Test | What it proves |
|---|---|
| `cursor_update_round_trips_and_pins_its_bytes` | the 11-byte layout, and a drawn cursor is not captured |
| `a_hidden_confined_cursor_is_captured` | the signal, and that it is type 26 |
| `a_hidden_cursor_that_is_not_confined_is_not_captured` | all four combinations of the table above |

`crates/windows-host/src/cursor.rs`, three, against the live desktop:

| Test | What it proves |
|---|---|
| `a_clip_rectangle_that_covers_the_desktop_is_not_confinement` | the unconfined case, on whatever desktop the rig has |
| `a_smaller_clip_rectangle_is_confinement` | a game-sized rectangle |
| `a_clip_rectangle_that_starts_inside_the_desktop_is_confinement` | an offset rectangle |

`crates/host/src/tests.rs`, two against the real engine:

- `a_game_that_takes_the_mouse_is_reported_to_the_viewer` — the capability is
  advertised, and both transitions arrive as `cursorUpdate` packets.
- `a_host_without_a_cursor_source_advertises_nothing`.

`crates/viewer/src/input.rs`, four on the rule: game mode locks, desk mode does
not, giving the mouse back unlocks, and a manual choice beats the game either way.

`crates/viewer/tests/cursor.rs`, two against a real pinned-TLS host:

- `a_game_that_takes_the_mouse_reaches_the_viewer` — both transitions reach the
  sink and `cursor_captured()`.
- `a_hidden_cursor_that_is_not_confined_is_not_reported` — neither half alone is
  a change, so nothing is sent.

`crates/oyna-win-ffi`, four on the new ABI 12 surface:

| Test | What it proves |
|---|---|
| `a_cursor_change_reaches_the_shell_callback` | the callback is forwarded with the right bit, and not at all after the session was cancelled |
| `the_auto_relative_rule_is_the_viewers_rule` | every captured/mode/manual combination matches `oyna_viewer::auto_relative` |
| `an_unknown_mode_or_manual_value_keeps_the_desk_default` | an unknown mode never locks, and an unknown manual value means auto |
| `a_null_session_has_no_cursor_state` | the getter answers `-1` instead of dereferencing null |

`crates/oyna-win-ffi/tests/game_input_api.rs`, `the_auto_relative_rule_is_the_shared_one`,
pins the truth table across the C ABI, and `header_layout.rs` pins the 80-byte
callback struct with `on_cursor_captured` at offset 64 and compares the header's
version define and new declarations with the crate.

## Verification

| Check | Mac | Rig (`win-pc`) |
|---|---|---|
| `cargo fmt --all -- --check` | clean | — |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean (`--exclude oyna-tauri`) |
| `cargo test --workspace --exclude oyna-tauri` | 1206 passed, 0 failed | 1121 passed, 0 failed |

The first rig run failed: `windows-sys` does not derive `Default` for
`CURSORINFO` or `RECT`, so the struct-update form did not compile. The Mac cannot
catch that, because `crates/windows-host` is Windows-only. Fixed in `7c1e0e65`.

The shell wiring was checked on Windows: `cargo test -p oyna-viewer` and
`cargo test -p oyna-win-ffi` pass (the FFI crate also with
`cargo clippy -p oyna-win-ffi --all-targets -- -D warnings`), and
`dotnet build windows-app/Oyna.WinUI.sln -c Release` and
`dotnet test windows-app/Oyna.WinUI.Tests` are clean.

## Still open

- **Mac, iPad and Android do not call `auto_relative` yet.** WinUI passes its
  mode and the person's toggle and acts on the answer; the other three shells
  still need the same wiring.
- **The rig check is owed:** "lock follows the game's menu/play transitions". It
  needs a game that takes the mouse, which is a hardware session.
- **The Mac host cannot read its own cursor**, so `cursor` is `None` there and
  the capability is not advertised. `CGEventSourceButtonState` and
  `CGDisplayHideCursor` are the equivalents; that is a separate change.
- **The position half of `CursorUpdate` is unused.** Plan 10's local cursor needs
  it; this milestone only uses the captured bit.
