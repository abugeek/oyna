# Phase 3 virtual display driver: 11-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M1 — "Driver with control IOCTLs". The plan's rig check is
"add/remove 50× without leaks (Driver Verifier on)", which needs test signing and
a reboot, so it is owed rather than done.

## What was built

`windows-driver/oyna-idd/` — a UMDF 2 indirect display driver against IddCx 1.10.

| File | What it is |
|---|---|
| `include/oyna_idd.h` | The control contract: device type, interface GUID, limits, three request structs, four IOCTLs |
| `driver/Driver.h` | Device and monitor state, WDF object contexts, callback declarations |
| `driver/Driver.cpp` | `DriverEntry`, device add, adapter init, the IOCTL dispatch |
| `driver/Monitor.cpp` | Mode list, the five monitor DDIs, the swap-chain drain thread |
| `driver/Edid.h`, `driver/Edid.cpp` | EDID 1.4 generation for the requested mode |
| `oyna-idd.inf` | Root-enumerated UMDF device, `IndirectKmd` upper filter, `IddCx0102` extension, the device ACL |
| `oyna-idd.vcxproj` | The Visual Studio driver project |
| `build.ps1` | Builds the package without the Visual Studio driver toolset |
| `test.ps1`, `tests/edid_test.cpp` | 139 checks on the generated EDID |

The driver creates one monitor shaped like the viewer and never reads a pixel:
Desktop Duplication and Windows.Graphics.Capture see the virtual output like any
other display, which keeps the existing zero-copy capture → NVENC path untouched.
The swap-chain thread borrows each surface and releases it in the same
iteration.

## The toolchain problem, and what it cost

The WDK's MSBuild integration — the `WindowsUserModeDriver10.0` platform toolset
that `oyna-idd.vcxproj` asks for — only installs into a Visual Studio version the
WDK recognises. The rig has Visual Studio 18 (toolset `v145`) and WDK
10.0.26100, which targets Visual Studio 2022 (`v170`), so the toolset is absent
and the project cannot be built there.

`build.ps1` drives `cl.exe` directly against the WDK headers and stub libraries
instead, then runs `stampinf` and `inf2cat`. It needs only an MSVC toolchain, so
it works today and will keep working in CI. The `.vcxproj` stays for whoever has
a matching Visual Studio.

Three things had to be discovered rather than guessed, and each is now a comment
in the source:

- `wudfwdm.h` uses the SAL annotations that `windows.h` pulls in, so a file that
  includes it first does not compile. `Edid.h` includes `windows.h` first.
- `WdfDeviceInitAssignSDDLString` is KMDF-only. UMDF takes the device object's
  security descriptor from the INF's `Security` value, so the ACL that lets a
  session add a monitor without an elevation prompt lives in `oyna-idd.inf`.
- The UMDF stub library imports `DbgPrintEx` from `ntdll.lib`, which the WDK
  toolset links implicitly and a hand-rolled link does not.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1126 tests, 0 failures (9 of them new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, table matches |
| `build.ps1 -Configuration Release` | rig `win-pc`, Windows 11, RTX 5070 | `oyna-idd.dll` 119,296 bytes, 0 warnings, 0 errors |
| `build.ps1 -Configuration Debug` | rig `win-pc` | `oyna-idd.dll` 123,904 bytes, 0 warnings, 0 errors |
| `inf2cat /os:10_X64,10_NI_X64` | rig `win-pc` | signability test complete, no errors, no warnings; `oyna-idd.cat` 1,128 bytes |
| `dumpbin /exports` | rig `win-pc` | one export, `FxDriverEntryUm` — what WUDFHost looks for |
| `dumpbin /imports` | rig `win-pc` | `KERNEL32`, `dxgi`, `d3d11`, `ntdll`, `AVRT`; IddCx resolves through the WDF function table, as it should |
| `test.ps1` | rig `win-pc` | 139 checks, 0 failures |

**Not verified: the plan's rig check.** "add/remove 50× without leaks (Driver
Verifier on)" needs the driver installed, which needs test signing
(`bcdedit /set testsigning on`) and a reboot. That changes boot configuration and
restarts the machine, so it is the owner's call, not something to do unattended.
The HLK basic display tests in the same row need a signed package and an HLK
studio setup.

## What the EDID checks found

`test.ps1` builds `tests/edid_test.cpp` against `driver/Edid.cpp` and runs it
over the real viewer modes (2732×2048 at 120 Hz, 2560×1440 at 240 Hz), the
fallback, 4K at 240 Hz where the pixel clock does not fit, 59.94 Hz, and both
ends of the accepted range. It found two bugs that would have been silent on the
rig — an EDID Windows rejects means the adapter arrives and the monitor does
not, with nothing said about why:

- **A small mode rounded its maximum pixel clock down to zero.** The
  range-limits descriptor's pixel clock field is in 10 MHz units, so 320×200 at
  24 Hz (2.8 MHz) became 0, which some parsers read as "no maximum" and others
  as invalid. It now floors at one step.
- **A mode above 255 Hz cannot be described by the range-limits descriptor**,
  whose rate fields are single bytes. The check now says so instead of failing:
  Windows takes the mode list from the driver rather than from these limits —
  Microsoft's own sample advertises 144 Hz under a 155 Hz ceiling — so the mode
  still works and the descriptor is only a hint.

## What the Rust tests pin

`crates/windows-host/src/virtual_display.rs`, nine new tests. The module is off
the Windows-only path on purpose, so it runs on a Mac, and the tests parse
`include/oyna_idd.h` rather than restating the constants — a change to the header
that the host does not follow fails here instead of becoming a misread IOCTL.

| Test | What it proves |
|---|---|
| `the_device_type_and_limits_match_the_header` | the device type, the HDR flag and the size and refresh bounds |
| `the_interface_guid_matches_the_header` | the GUID, in the byte order a `GUID` has in memory |
| `the_ioctl_codes_match_the_header` | all four `CTL_CODE` values, recomputed from the header's own arguments |
| `the_add_monitor_struct_matches_the_header` | field order, size and every offset |
| `the_update_modes_struct_matches_the_header` | the same for the update request |
| `the_status_struct_matches_the_header` | the same for the status reply |
| `a_request_carries_its_own_size` | the driver's `Size` check has something to check |
| `a_viewer_outside_the_range_is_clamped_not_refused` | a viewer slightly outside the range gets the nearest mode, not a failed add |
| `a_status_with_no_monitor_says_so` | "already there" is distinguishable from "the add failed" |

## Secure Boot blocks test signing on the rig

Tried 2026-11-07, with the owner at the machine:

```
bcdedit /set testsigning on
An error has occurred setting the element data.
The value is protected by Secure Boot policy and cannot be modified or deleted.
```

`Confirm-SecureBootUEFI` reports `True` on the ASUS board. So the driver cannot
be installed on the rig by test signing at all. There are exactly two ways
forward, and both are the owner's call:

1. **Turn Secure Boot off in the UEFI** (Boot → Secure Boot → OS Type: Other OS,
   or disable it outright). Two minutes at the keyboard, reversible, and
   BitLocker is off on both volumes so there is no recovery-key risk. It does
   weaken the machine's boot security while it is off.
2. **Get the EV certificate** and use attestation signing, which is the shipping
   path anyway and needs no firmware change.

A Hyper-V VM was considered and rejected: there is no Windows image on the
machine, so it would mean a multi-gigabyte download and a full install, and it
would not exercise the real GPU or the capture path.

The self-signed test certificate created while trying this was removed from
`Root`, `TrustedPublisher` and `My`, and its private key deleted, so the machine
is as it was found.

## What is owed

1. **A way to install the driver**: Secure Boot off, or the EV certificate. Then
   `pnputil /add-driver oyna-idd.inf /install` and the plan's add/remove 50× with
   Driver Verifier on.
2. **The EV certificate**, for attestation signing. Test signing is enough to
   prove the driver works; it is not enough to ship it.
3. **11-M2**, the host integration: open the interface, add the monitor, wait for
   the OS to activate it, select it as the capture output, remove it on end.

## What changed

- `windows-driver/oyna-idd/` — new: the driver, its INF, its project and its
  build script.
- `crates/windows-host/src/virtual_display.rs` — new: the host's mirror of the
  control contract, with the drift tests above.
- `crates/windows-host/src/lib.rs` — registers the module.
