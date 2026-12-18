# Phase 3 controller driver detection and install: 04-M4

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the host reports what the controller driver looks like, the shell offers
to install it the first time a viewer's pad is refused, and the release ships
the installer with a pinned hash. The plan's rig check — a fresh Windows user,
prompt, install, pad works without an app restart — is **owed**: the driver is
already installed on the rig, so the "missing" path cannot be exercised there.

## Commits

| Commit | Milestones |
|---|---|
| `a82826bd` | 04-M4 (detection, status, ABI 10, prompt, packaging) |
| `ed3207d7` | the probe's `unsafe` allowance |
| `f3843620` | the trait import the Windows build needed |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 67 test binaries, 1050 tests, 0 failures |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 67 test binaries, 0 failures |
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj -c Debug -p:Platform=x64` | rig `win-pc` | Build succeeded, 0 errors |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig's `master` stayed at `c4d5038a`; the runs used a detached worktree at
`f3843620`.

Two Windows-only failures were caught by the rig and not by the Mac, which is
the point of running both: the workspace denies `unsafe_code` and the version
probe is a Win32 call, and `WindowsGamepads::driver` comes from a trait the FFI
module did not import.

## What the tests actually pin

`crates/host/src/backend.rs`, six tests:

| Test | What it proves |
|---|---|
| `a_present_driver_with_a_version_is_ready` | a present device is ready, and the version reaches the status line |
| `a_present_driver_without_a_version_is_still_ready` | an unreadable version does not turn a working driver into a broken one |
| `an_absent_driver_is_missing` | the case the shell offers an install for |
| `a_failed_probe_is_not_reported_as_missing` | "we could not look" is not "it is not there" |
| `a_probe_error_wins_over_a_present_device` | a device that would not open is a failure, not a working driver |
| `a_platform_with_no_driver_reports_missing` | the Mac host's default, so it never shows an install prompt |

`crates/oyna-win-ffi/tests/header_layout.rs` pins the ABI: version 10, and
`OynaHostStatus` at 36 bytes with `controller_driver` at 28 and `pads_refused`
at 32.

## Design notes worth keeping

- **The decision is a pure function of the probe.** A platform fills a
  `DriverProbe` from whatever its API gives it and `classify` turns it into the
  status. That is what makes "detection unit tests with a fake device list"
  possible without a driver, and it is why the probe error is a separate case
  rather than a flavour of missing.
- **The trigger is the refusal, not the driver state.** A person who never uses
  a controller is never asked. The engine now reports a refused pad to the
  observer, the FFI counts them, and the shell offers the installer when the
  count rises while the driver is missing. A probe that failed only logs: the
  driver may well be there, and an install would not help.
- **The version comes from the driver's own file.** The device interface does
  not expose one, so the probe reads `ViGEmBus.sys`'s version resource. The root
  block is the fixed file info, which needs no language or code page — the
  alternative is guessing at a locale and getting nothing on some machines.
- **The installer is not in the source tree.** It is a third-party signed
  binary. `packaging/velopack.json` names it and pins its SHA-256; the release
  script checks the hash, copies the file beside `Oyna.WinUI.exe` and writes the
  hash to a `.sha256` sidecar; the app verifies the sidecar before running it.
  With no installer configured — which is what a source build is — the offer
  opens the official release page instead. A replaced installer is the one thing
  this path must not do quietly.
- **One ask, not a nag.** `_driverPromptShown` is per run, so a person who
  declines is not asked again until they restart the app.
- **`NOTICE` gained the driver.** ViGEmBus is BSD-3-Clause and is installed by
  its own installer under its own terms; Oyna does not redistribute it.

## Still open

- **The rig check.** A fresh Windows user: prompt, install, pad works without an
  app restart. The driver is installed on the rig, so this needs a clean VM or a
  driver uninstall.
- **The installer itself.** `packaging/velopack.json` has `installerPath` and
  `sha256` empty. Filling them is a release decision — which ViGEmBus build to
  ship — and the release script refuses to pack a configured installer whose
  hash does not match.
- **04-M5.** The latency probe hook: a host timestamp on every `update`, for the
  13-M0 harness.
