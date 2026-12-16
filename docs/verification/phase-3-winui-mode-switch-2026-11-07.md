# Phase 3 WinUI mode switch: 02-M3 (Windows row)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Windows viewer's Desk/Game/Auto switch and the chip an automatic
switch shows. The state machine, the policy and the wire messages were already
merged (`crates/viewer/src/mode.rs`, `crates/host/src/game_detect.rs`); this is
the shell that drives them.

## Commit

| Commit | Milestones |
|---|---|
| `86708fd1` | 02-M3 (WinUI row) |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj` | rig (`win-pc`, Windows 11, RTX 5070) | succeeded, 0 warnings, 0 errors |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini (macOS 27.2, arm64) | 64 test binaries, 1010 tests, 0 failures |
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this branch;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

The plan's rig check ("switch modes on the Windows viewer while a game goes
full-screen") is still open: it needs a person at the machine with a game to
launch. What is verified here is that the shell compiles against the ABI the DLL
exports, and that the state machine it drives is covered by
`crates/viewer/tests/mode.rs`.

## What the switch does

| Element | Behaviour |
|---|---|
| `ModeSwitch` | hidden until `oyna_session_game_capability` is non-zero, so a host that cannot apply the settings is never asked to |
| `Desk` / `Game` | `oyna_session_set_mode`, which pins the mode and stops the automatic sources |
| `Auto` | `oyna_session_clear_mode_pin` — "auto" is not a mode but the absence of a pin |
| `ModeChip` | shown for three seconds on an automatic switch, with an Undo that pins desk mode |

## Design notes worth keeping

- **"Auto" is the absence of a pin, not a third mode.** The wire has two modes
  and a `pinned` flag; a third button that sent a third value would need a
  protocol change and would still have to mean "unpinned". The switch therefore
  reads `(pinned, mode)` and writes either a pin or a clear.
- **`_modeUpdating` guards the restore path.** When the host refuses a request,
  the switch is put back where the session actually is. Without the guard that
  `IsChecked` assignment fires `Checked` and sends the opposite request, which
  is a loop the person cannot escape.
- **The chip is not shown for a person's own choice.** They just pressed the
  button; a chip telling them what they did is noise. It is shown only for
  `ModeSourceController` and `ModeSourceFullscreen`, which is where the person
  did nothing and needs to know why the picture changed.
- **Undo pins desk mode rather than clearing the pin.** Clearing would hand the
  session straight back to the source that just switched it, and the chip would
  reappear a second later. Pinning desk is the only undo that stays undone.
- **The switch is refreshed on `Streaming` and on the first `StreamInfo`.** The
  host's capabilities arrive before the first frame, so both are late enough;
  refreshing on both means a reconnect that changes the host's capabilities is
  picked up without a new window.

## Still open

- The plan's rig check: switch modes on the Windows viewer while a game goes
  full-screen, and confirm the chip and the Undo.
- The Mac, iOS and Android rows of 02-M3, which need the same switch in
  `apple-client-core` and the Android shell.
- 02-M2 (NVENC rate-control reconfigure without an IDR), which is what makes a
  mode switch cheap on the host.
