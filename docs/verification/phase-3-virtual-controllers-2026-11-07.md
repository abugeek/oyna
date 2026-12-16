# Phase 3 Windows virtual controllers: 04-M2 and 04-M3

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: each pad a viewer attaches becomes an Xbox 360 controller on the PC that
every game sees, with rumble going back to the viewer. The engine already owned
slot assignment (04-M1); this is the driver side.

## Commits

| Commit | Milestones |
|---|---|
| `5f1c7e65` | 04-M2, 04-M3 |
| `a867e842` | fix: the gamepad test needs `PAD_B` in scope |
| `c7cc58db` | test: plug a real virtual pad and read it back through XInput |
| `77eb106f` | fix: the test needs the unsafe allowance and a zeroed state |
| `7a80abe8` | test: a game's rumble reaches the viewer |
| `6be5d858` | fix: the tests share the machine's four XInput slots |

## The driver

ViGEmBus 1.22.0 was installed on the rig on 2026-11-07 with the owner's
approval. The installer's Authenticode signature is valid and signed by
"Nefarius Software Solutions e.U."; the driver loaded without a reboot.

```
Nefarius Virtual Gamepad Emulation Bus   ROOT\SYSTEM\0002   OK
ViGEmBus                                 Running            C:\WINDOWS\system32\drivers\ViGEmBus.sys
```

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo test -p oyna-windows-host --features vigem-tests --test vigem_pads` | rig (`win-pc`, Windows 11, RTX 5070, ViGEmBus 1.22.0) | 5 tests, 0 failures |
| `cargo test -p oyna-windows-host` | rig | 34 tests, 0 failures |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig | all binaries pass |
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 64 test binaries, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this commit;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

## What the tests actually prove

`crates/windows-host/tests/vigem_pads.rs`, five tests, opt-in behind
`--features vigem-tests` because they need the driver and a desktop session. A
machine without the driver fails loudly rather than skipping.

| Test | What it proves |
|---|---|
| `the_driver_is_available` | `Client::connect` reaches ViGEmBus |
| `a_plugged_pad_appears_in_xinput_and_carries_the_buttons` | the pad appears in XInput, A reaches it, B replaces A, the release clears it, and detach unplugs it |
| `four_pads_get_four_slots` | four pads are four controllers, which is the plan's "Gamepad Tester shows 4 pads" |
| `rumble_a_game_asks_for_reaches_the_viewer` | `XInputSetState` — the call a game makes — reaches the viewer's callback, names the slot that owns the pad, and keeps the left motor the harder one |
| `detaching_twice_is_harmless` | a session end after a keep-alive timeout already detached does not panic or unplug someone else's pad |

`crates/windows-host/src/gamepad.rs`, six unit tests on the report conversion:
every protocol button lands on its XInput bit, `PAD_GUIDE` moves to 0x0400,
Share and the paddles are dropped, a trigger maps the ends exactly, a stick
passes through with up still up, and a neutral snapshot is a neutral report.

## Design notes worth keeping

- **`vigem-client`, not direct `DeviceIoControl`.** The IOCTL set is small but
  the struct layouts are not, and a wrong `XUSB_REPORT` offset is a silent wrong
  button rather than an error. The crate is MIT, is already in the dependency
  graph's `winapi` family, and its `XButtons` constants are the XInput bits the
  protocol already speaks.
- **The protocol's low button bits are the XInput bits.** `PAD_DPAD_UP` through
  `PAD_Y` are 0x0001..0x8000, exactly `XINPUT_GAMEPAD_*`, so the low half passes
  through unchanged. Only `PAD_GUIDE` moves (bit 16 to 0x0400), and Share and
  the paddles are dropped because an Xbox 360 pad has no bit for them.
- **Every kind becomes an Xbox 360 pad (G5).** A DualSense or a Switch Pro still
  works, because the viewer's own mapping has already put its buttons in the
  Xbox layout (plan 05 M1). DS4 emulation is a later decision, behind the same
  trait.
- **Targets are plugged lazily and unplugged on detach.** A game never sees a
  pad nobody holds, and a viewer that vanishes leaves no phantom controller.
- **A repeated snapshot is not an IOCTL.** A viewer sends a keep-alive every
  50 ms; the game sees no difference, so the sink compares against the last
  report and skips the call.
- **Unplug before joining the rumble thread.** The driver aborts the pending
  notification request on unplug, which is what lets the thread's blocking poll
  return. Joining first would hang.
- **A pad without rumble is still a pad.** If the notification request fails the
  attach still succeeds and the viewer simply never feels anything, which is
  logged rather than refused.
- **The tests take turns.** The XInput pad space is four slots for the whole
  machine, so `four_pads_get_four_slots` alone fills it. They passed alone and
  failed together until a gate made them serialise.

## Still open

- 04-M4: driver detection in host status (`controllerDriver: missing | ok(v) |
  failed`), the install prompt, and packaging the installer beside the app. The
  detection half is now trivial — `WindowsGamepads::available()` is the check —
  but the prompt and the packaging are UI work.
- The plan's rig check with a person at the machine: a physical pad on a viewer
  driving a game, and rumble from that game reaching the pad. The XInput and
  rumble paths are proven; what is not is a real game and a real hand.
- 05-M4's rig check (an Xbox pad and a PS pad on the Windows viewer), which now
  has a working host side to talk to.
