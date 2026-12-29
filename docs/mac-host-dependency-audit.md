# Native Mac host dependency audit — 2026-12-27

Review only; no features, user permissions, installers, or deployed builds were changed. Source checkout HEAD `edff34b6` had local modifications; findings describe the inspected working copy, not a newly qualified release. Static references and existing packaging prove dependencies, not that real-device workflows currently pass.

## What is duplicated, and what is not dead?

| Component | Actual consumers observed | Consequence of removing it now |
| --- | --- | --- |
| Native Mac app's Rust-engine integration | Current native menu-bar app | Breaks its normal signed-in host flow. Keep. |
| Swift command-line host and older server engine | Native direct installer bundle; login-window option; standalone developer tool; existing integration and CI tests | Existing direct package cannot build as configured; advanced headless/restart usage and test/tooling routes would be lost. Do not delete blindly. |
| Shared `OynaHostKit` | Native Mac UI, command-line host, privileged component, test suites | The GUI imports it in 20 Swift files. Entire package cannot be treated as legacy. |
| `OynaHostFfi` | Native Mac bridge and UI; five GUI files explicitly import it | Renaming the bridge is not separating actual app dependencies. Preserve current portable functionality. |
| Privileged component | Existing direct app, optional host-related settings and protected system operations, package/signing checks | Not justified for Mac Store distribution. Do not remove from direct app without an explicitly approved product change and safe upgrade behavior. |
| Core/rendering libraries | Current Apple clients and render tests | Prior separate link experiment and sandbox probe passed; no evidence of a need to rewrite Rust or native UI. Probe is not a full viewer. |

Measured overlapping source areas: CLI main 513 lines, related display self-test 377 lines, older server 1,877 lines; together 2,767 lines. The current native Rust-engine integration is 386 Swift lines, but the figures are not directly comparable because it delegates implementation to the portable core. 2,767 lines is a review scope, **not a verified deletion count**. Many types have indirect consumers even when an individual class is not mentioned outside the kit.

## User-visible product dependency

`docs/vision.md` explicitly traces Oyna's original motivation to a headless Mac mini used from Windows. It lists headless computers among the target audience, and the native app already exposes a separate optional login-window setting in Settings and onboarding. Start when the owner signs in is a distinct feature. Therefore signed-in use, pre-login/headless support, and a standalone development CLI are separate decisions; deleting one is not evidence the others can be removed. The exact notarized release's advanced behavior is not independently verified.

Privileged functionality also intersects with other host-side settings and tests; omitting the login-window option alone does not establish that the entire privileged component is unused. Do not weaken or bypass any permission or consent requirement while considering removal.

## Build, distribution and test consumers

- `macos-host/Package.swift`: builds the executable plus shared Mac libraries and kit tests.
- `macos-host/App/project.yml`: native app target depends on the kit, host bridge, render/drop libraries and helper. The current direct app bundles the CLI as part of packaging.
- `macos-host/App/build.sh`, `scripts/make-macos-installer.sh`: existing direct packaging and signing expect the CLI and helper; the tested package is signed and notarized under the intended team.
- `.github/workflows/macos-host.yml`, `ios-client/test-mock.sh`, other existing mock/synthetic rig scripts: depend on the command-line binary. CI package tests and synthetic fixtures are not equivalent to device tests or a legitimate Store target.
- `package.json`: the current `build:macos` points at the kit/CLI build, while the native GUI build entry point is `macos-host/App/build.sh`; correct the naming and documentation without losing developer tooling.

## What is safe to do now?

1. Correct stale Tauri/WinUI documentation and Mac build-command labels (Tauri was removed in commit `7105e741`). These are misleading developer instructions, not a justification to delete live source.
2. Freeze a reproducible known source snapshot and establish the notarized direct Mac/iPhone TestFlight functional baseline on explicitly authorized devices through normal user-granted permissions. Test start, decline, end, reopen; older development-signed behavior is not proof of the exact release.
3. Preserve signed-in, consent-based functionality; treat headless/pre-login, dedicated CLI, advanced display, and protected host-only operations as explicitly optional product decisions. If the owner chooses retirement, validate conventional sharing, direct packaging, upgrades and rollback before deleting anything, and replace test-tool references only after equivalent qualification.
4. If the owner wants a Mac App Store viewer, use shared pieces in an independent sandboxed native build target with no host-only code/resources; this is a distinct user job and the tested scaffold is not itself a working viewer. No submission before functionality, isolation and Store signing validation.

**Recommendation:** retain the already signed direct host and the currently active source dependencies for now; simplify the product/build structure and remove legacy code only after the product requirements and dependency evidence justify the deletion. The headless origin is a reason to make an intentional decision, not an excuse for indefinite duplication. No runtime test, new certificate, remote session, or upload was performed in this audit.
