# 04 — Windows host: virtual controllers via ViGEmBus

Decision G3 (ViGEmBus first). Spike G-S1 gates M2+. Dependencies: 03-M1/M2.

## Goal

Each pad attached on any viewer appears on the PC as an Xbox 360 controller
that every game sees, with rumble going back to the viewer.

**User-visible outcome:** the first time a controller is used, Oyna on the PC
asks once to install the controller driver; after that, controllers just work,
player numbers follow join order, and rumble works.

**Non-goals:** DS4 emulation (G5), an own driver (later, behind the same trait),
Mac host controllers (G1).

## Current state (verified)

- `crates/host/src/backend.rs` `InputSink` has no gamepad method; type 16 is
  logged only. `crates/windows-host` has no ViGEm code.
- Packaging is Velopack (`windows-app/packaging`); the PC app runs per-user.

## Design

### Trait

```rust
// crates/host/src/backend.rs
pub trait GamepadSink: Send {
    fn attach(&mut self, slot: u8, kind: PadKind) -> Result<(), GamepadError>;
    fn update(&mut self, slot: u8, state: &PadState);
    fn detach(&mut self, slot: u8);
    /// Rumble from the game, delivered on the engine's thread.
    fn set_rumble_listener(&mut self, listener: Box<dyn FnMut(u8, u16, u16) + Send>);
}
```

The engine owns slot assignment (plan 03); the sink only talks to the driver.
A `NoGamepads` sink is used when the driver is missing, and the host then does
not advertise `gamepad`.

### ViGEm backend (`crates/windows-host/src/gamepad.rs`)

- Client: the `vigem-client` crate if G-S1 confirms its licence and rumble
  support, otherwise direct `DeviceIoControl` calls to the ViGEmBus device
  interface (small, documented IOCTL set). Behind `#[cfg(windows)]`.
- One bus connection per host process; one `Xbox360Wired` target per slot,
  plugged on attach, unplugged on detach and on session end. Targets are
  plugged lazily so a game never sees a pad no one holds.
- `update` writes `XUSB_REPORT` directly (no allocation, R7); trigger scaling
  16 → 8 bit; Guide maps to `XUSB_GAMEPAD_GUIDE`.
- Rumble: register the X360 notification; large/small motor `u8` → `u16`
  (`v * 257`) → engine listener → plan 03 `Rumble`.
- Runs in the host process, not the capture worker (`oyna-win-host.exe`), so
  input never waits on capture.

### Driver presence and install

- Detect: open the ViGEmBus interface (`SetupDiGetClassDevs` with its GUID) and
  read its version. Advertised in host status as `controllerDriver:
  missing | ok(version) | failed(reason)`.
- Install: the PC app shows "Controllers need a small driver (ViGEmBus). Install
  now?" the first time a viewer attaches a pad while the driver is missing. Yes
  runs the signed ViGEmBus installer we ship beside the app (checksum pinned in
  the package manifest) elevated with one UAC prompt; we never install silently
  or at app install time. A reboot request from the installer is passed on.
- The viewer meanwhile gets `PAD_ASSIGN` refused with reason "driver missing",
  and shows "Controller not available on <PC> yet".
- Licence and notice: ViGEmBus (BSD-3-Clause) added to `NOTICE` and
  `deny.toml` allow list as needed.

### Steam Input and physical pads

- If Steam Input is on, Steam may also wrap our virtual pad: G-S1 records the
  behaviour; the compatibility table (plan 13) documents it.
- Physical pads on the PC keep their own slots; our slots start after them in
  XInput numbering — expected and documented.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `GamepadSink` trait, `NoGamepads`, engine wiring | recording-sink tests (with 03-M2) | — |
| M2 | ViGEm backend: attach/update/detach | Windows-only tests behind `--features vigem-tests` (needs the driver; run on the rig) | `XInputGetState` reflects viewer input; Gamepad Tester shows 4 pads |
| M3 | Rumble listener → OYN2 16 | unit test of motor scaling; rig test | rumble from a game reaches the viewer |
| M4 | Driver detection, status, install prompt, packaging of the installer | detection unit tests with a fake device list | fresh Windows user: prompt → install → pad works without app restart |
| M5 | Latency probe hook: host timestamp of every `update` for 13-M0 | — | button → `XInputGetState` p95 recorded |

## Failure and recovery

- Driver missing or failing → `NoGamepads`, clear status, viewer notified.
- `vigem_target_add` fails (driver busy) → retry once after 500 ms, then refuse
  the slot with a reason.
- Host process crash → ViGEmBus removes the process's targets itself (verify in
  G-S1); no ghost pads.
