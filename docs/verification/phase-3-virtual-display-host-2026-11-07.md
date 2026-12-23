# Phase 3 virtual display host integration: 11-M2, first half

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M2 — "Host integration: add, select, capture, remove". This
record covers the driver client, the monitor's lifetime and finding the output
to capture. The engine wiring — the "Match this screen" switch, the display
capability gate and handing the index to the capture pipeline — is the rest of
M2 and is not in this record.

## What was built

`crates/windows-host/src/virtual_display.rs` grew from the contract mirror into
the host's side of the driver.

| Piece | What it is |
|---|---|
| `DriverHandle` | Opens the driver's device interface by GUID through SetupAPI and sends the four IOCTLs with `DeviceIoControl` |
| `VirtualDisplayDriver` | The trait the lifecycle talks to, so it can be tested without a driver installed |
| `VirtualDisplay` | Owns the monitor's lifetime: added when a session needs it, removed when the session ends |
| `MonitorInfo`, `monitors()` | The displays this machine is scanning out |
| `find_virtual_monitor` | The index of the virtual display, by the name the EDID gives it |
| `wait_for_virtual_monitor` | Polls until the OS has activated it |

## Two decisions worth keeping

**A rate change is an update, not a remove and add.** `UPDATE_MODES` changes the
mode list in place. A remove and add would make Windows re-place the display in
the topology, and the capture output would disappear for a moment — which is
exactly the moment a session is starting.

**The host waits for the OS before capturing.** The driver reports the monitor
to the OS, but Windows takes a moment to bring the output up. Capturing before
that would capture the wrong screen, and the person would see their own desktop
instead of the game. `wait_for_virtual_monitor` polls, retries a failing
enumeration rather than giving up on the first error, and finds the output by
the name the EDID's monitor-name descriptor gives it.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1137 tests, 0 failures (11 of them new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` | clean — this is what compiles the SetupAPI and `DeviceIoControl` code |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 1049 tests, 0 failures |
| `build.ps1 -Configuration Release` | rig `win-pc` | `oyna-idd.dll` 119,296 bytes, inf2cat no errors, no warnings |
| `test.ps1` | rig `win-pc` | 139 EDID checks, 0 failures |

**Not verified: anything that needs the driver installed.** `DriverHandle::open`
has been compiled but never run against a real driver, because that needs test
signing and a reboot. The first thing to try once the driver is installed is
`DriverHandle::open` followed by `status()`, which should report
`monitor_count: 0` before any add.

## What the tests pin

Eleven new tests in `crates/windows-host/src/virtual_display.rs`. The lifecycle
and the discovery are behind a trait and a closure, so they run on a Mac with no
driver and no Windows.

| Test | What it proves |
|---|---|
| `the_guid_u128_is_the_same_guid_as_the_byte_array` | the two forms of the interface GUID agree, including the little-endian first three fields |
| `showing_a_monitor_adds_it_and_dropping_removes_it` | the ordinary path |
| `a_rate_change_is_an_update_not_a_remove_and_add` | the decision above, as a call sequence |
| `a_size_change_is_an_add` | a new size needs a new EDID, so it is a new monitor |
| `hiding_twice_removes_once` | a session that ends twice does not remove a monitor twice |
| `a_failed_add_is_not_remembered` | a monitor that was never added is not removed later |
| `the_virtual_monitor_is_found_by_name` | the output is found among real display names |
| `a_machine_without_the_virtual_monitor_finds_nothing` | no false match on a machine without the driver |
| `waiting_returns_the_index_once_the_os_activates_it` | the wait returns as soon as the output appears, not after the full timeout |
| `waiting_gives_up_after_the_attempts` | a display that never arrives is an error, not a hang |
| `a_failing_enumeration_is_retried_rather_than_fatal` | the display service starting up is not a failure |

## What is owed

1. **The rest of M2**: the "Match this screen" switch, the display capability
   gate from plan 08, and handing the index to the capture pipeline.
2. **Test signing and a reboot**, then the plan's add/remove 50× with Driver
   Verifier on, and `DriverHandle::open` against the real driver.
3. **The EV certificate**, for attestation signing.

## What changed

- `crates/windows-host/src/virtual_display.rs` — the client, the lifecycle, the
  discovery, and eleven tests.
- `crates/windows-host/Cargo.toml` — the `windows` crate features the client
  needs: `Win32_Devices_DeviceAndDriverInstallation`, `Win32_System_IO`,
  `Win32_Storage_FileSystem` and `Win32_Security`.
