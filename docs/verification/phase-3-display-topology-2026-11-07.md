# Phase 3 display topology store: 11-M3, first half

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M3 — "Topology save/restore, crash recovery". This record
covers the store and its rules. The `SetDisplayConfig` calls behind the trait,
and wiring the store into the session, are owed.

## Why this came before M2's switch

The owner chose that matching the viewer's screen makes the PC's own screen go
dark for the session. That is the reliable option — the game is necessarily on
the display being captured, so no window move is needed — and it is the one that
can leave someone standing next to a black screen with no way back if the host
dies mid-session.

So the store is load-bearing for the switch rather than a follow-on: the switch
must not be able to blank a screen until the store can put it back.

## What was built

`crates/windows-host/src/topology.rs`.

| Piece | What it is |
|---|---|
| `DisplayPath` | One path: source, target, active, position, size, refresh |
| `DisplayTopology` | Every path, active or not |
| `DisplayConfig` | The OS calls the store needs, as a trait |
| `WindowsDisplayConfig` | The real thing: `QueryDisplayConfig` and `SetDisplayConfig` |
| `TopologyStore` | The file: save, load, clear |
| `TopologyGuard` | Saves on `begin`, restores on drop, including on a panic |
| `recover`, `recover_at_start` | Puts back what a crashed run left behind, at host start |

## The three rules

**`begin` saves before the caller changes anything.** A failure there means
nothing was touched, so the caller must not change anything either. The
alternative — change first, save after — has a window where a crash leaves no
record of what to restore.

**A restore that fails leaves the file.** The file is cleared only after a
restore that worked. A failed restore has to be retried at the next start, not
forgotten, because forgetting it is exactly the black-screen case.

**A file that will not parse is discarded.** Nothing can be restored from it,
and leaving it would make every start fail the same way. It is logged as a
warning and removed.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1147 tests, 0 failures (10 of them new) |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 1059 tests, 0 failures |

| `the_real_display_configuration_is_readable` (ignored, run in the interactive session) | rig `win-pc` | passes: `source 0 -> target 4355: 2560x1440 at 300.002 Hz, desktop (0, 0)`, 1 path, 72 bytes of path info, 128 bytes of mode info |
| `the_real_display_configuration_round_trips` (ignored, run in the interactive session) | rig `win-pc` | passes: the same configuration applied back with no display appearing, vanishing or changing size or rate |
| `the_crash_path_round_trips_through_the_file` (ignored, run in the interactive session) | rig `win-pc` | passes: capture, write, read back, apply, clear — the whole crash path against the machine's own displays |

All three were run with someone at the machine, through a scheduled task in the
logged-in session, and the task was deleted afterwards.

**Not verified: a session that actually blanks the screen.** Every test above
applies the configuration that is already there, so nothing has yet turned a
display off and back on. That needs the switch, which is the rest of M2.

## Two things running it found

**`QDC_ALL_PATHS` needs elevation.** The first version captured every path,
including the ones that were connected but dark, on the reasoning that a dark
display has to be restored dark. On the rig it failed with
`ERROR_ACCESS_DENIED` for an ordinary user — which would have made the host
demand admin just to save a topology. `QDC_ONLY_ACTIVE_PATHS` is both
unprivileged and sufficient: a display that was dark before the session is never
turned on, so there is nothing to put back, and supplying only the active paths
to `SetDisplayConfig` turns everything else off, which is exactly the "only the
virtual display" step.

**`QueryDisplayConfig` needs the interactive desktop.** Over SSH the process is
in session 0 and the call fails with access denied, so the test cannot be run
the way the rest of the rig checks are. It was run through a scheduled task in
the logged-in session instead, and the task was deleted afterwards. This is
worth knowing for the host itself: it runs in the user's session, so it is fine,
but any future service-shaped host would not be.

## What the tests pin

Ten tests in `crates/windows-host/src/topology.rs`. The OS calls are behind a
trait, so they run on a Mac with no display attached.

| Test | What it proves |
|---|---|
| `begin_saves_the_topology_before_anything_changes` | the file exists before the caller touches the display, and `begin` itself changes nothing |
| `dropping_the_guard_puts_the_topology_back` | the ordinary path, and that a clean end clears the file |
| `a_restore_that_fails_leaves_the_file_for_the_next_start` | the black-screen case: a failed restore is retried, not forgotten |
| `restoring_twice_applies_once` | an explicit restore followed by the drop does not apply twice |
| `recover_puts_back_what_a_crash_left` | a host that died with the screen dark is repaired at the next start |
| `recover_does_nothing_when_there_is_no_file` | the ordinary start is untouched |
| `an_unreadable_file_is_discarded_rather_than_retried_forever` | a corrupt file does not fail every start |
| `an_empty_topology_is_not_restored` | an empty file is not a topology |
| `the_topology_round_trips_through_the_file` | negative coordinates and millihertz survive the file |
| `the_real_display_configuration_is_readable` | the rig's real display configuration is read and summarised (ignored by default) |
| `the_real_display_configuration_round_trips` | the same configuration applies back unchanged (ignored by default) |
| `only_the_active_paths_are_reported_as_scanning_out` | an inactive path is a connected-but-dark display, and is not counted as scanning out |

## What is owed

1. **`TopologyGuard::begin` around the session**, which is the half that
   actually blanks the screen and puts it back.
2. **The rest of M2**: the "Match this screen" setting and per-session override,
   the display capability gate, and handing the index to the capture pipeline.
3. **The rest of M2**: the "Match this screen" setting and per-session override,
   the display capability gate, and handing the index to the capture pipeline.
4. **Test signing and a reboot**, for the driver checks in the M1 record.

## What changed

- `crates/windows-host/src/topology.rs` — new: the store, the guard, the
  recovery, and ten tests.
- `crates/windows-host/src/lib.rs` — registers the module.
