# Oyna external security audit — scope

Status: draft, prepared 2026-11-02 (SEC9). Not scheduled yet; plan 13 rule 11
requires the audit **before the first public release**, not before Phase 1
closes.

## Why

Oyna streams a Mac's screen and input to another device. A bug in pairing,
transport, the file path or the login-window helper is remote code execution or
a full screen leak. The Phase 1 threat model is in
[`threat-model.md`](threat-model.md); this document tells an external auditor
what to attack, how to build it and what we already know.

## In scope

1. **Pairing and trust.** `crates/pairing`, `crates/device`,
   `crates/core` (trust store, revocation), the compare code + emblem flow, and
   the one-off visitor consent path (`crates/host/src/admission.rs`,
   `macos-host/App/Sources/HostApp/AppPrompter.swift`).
2. **Session TLS and keys.** `crates/core` (rustls 1.3, device certificates),
   `crates/oyna-transport/src/crypto.rs` (AES-256-GCM, per-session key from the
   TLS exporter, replay window), and the resume path
   (`crates/viewer/src/resume.rs`) for token/session confusion.
3. **New OYN2/OYN1 packet types.** Cursor shape and update
   (`crates/protocol/src/input_udp.rs`), motion hints
   (`crates/oyna-transport/src/motion.rs`), audio datagrams
   (`crates/oyna-transport/src/audio.rs`), input batches, tiles
   (`fuzz/fuzz_targets/tile_codec_decode.rs`), capabilities JSON
   (`HostFeatures` in `crates/viewer`).
4. **File transfer.** `crates/protocol/src/files/*`, `crates/host-macos/src/files.rs`
   (quarantine, `O_NOFOLLOW`, never-overwrite link), the viewer sender, and the
   visitor prompt once SEC6 ships.
5. **Login-window helper and privileged daemon.** `macos-host/Sources/OynaHostKit/LoginWindowInstaller.swift`,
   the `--login-window` mode, `oyna-privileged`'s four XPC calls and the
   code-signature caller check. Explicitly review the unsplit helper (residual
   risk R1): what can a parser or protocol bug reach when it runs in the
   login-window context?
6. **Update channel.** Velopack configuration and `windows-app/scripts/release-windows.ps1`
   once a signing certificate exists; the Mac DMG/notarization path
   (`scripts/make-macos-installer.sh`).
7. **Logging and diagnostics.** `scripts/check-log-secrets.py`, every
   `tracing::` call that carries peer-supplied data.

## Out of scope

- The frozen Tauri viewer (`src-tauri/`), kept only as a reference.
- Plan 20 (local-input/privacy curtain), plan 05 (virtual display) and plan 12
  R2–R4: deferred to Phase 2, no code to review.
- The OS, GPU drivers, VideoToolbox, Media Foundation, WinUI and the Windows
  App SDK themselves; report only where Oyna's integration crosses a boundary.
- Accessibility and UX review (separate plans 15 and 16).
- An audit of the third-party provider (the Mac's own screen-sharing service).

## Known issues (assess, do not re-report as new)

| # | Issue | Where |
|---|---|---|
| R1 | Login-window helper is one root-context binary, not the media/net split the plan asks for | `threat-model.md` R1 |
| R2 | DMG and Velopack artifacts are unsigned; feed URLs are placeholders | R2 |
| R4 | One-off consent is a human decision; the prompt names the peer address only | R4 |
| R5 | mDNS is unauthenticated and the SRV target is the Local Host Name | R5 |
| R6 | Resume tokens are in memory only; a host restart ends a resume | R6 |
| R7 | No Mac-output mute/restore during a session (SC4 is not implemented) | R7 |

## Build and run

```bash
git clone <repo> oyna && cd oyna
git checkout phase-1
cargo test --workspace --exclude oyna-tauri
cargo clippy --workspace --all-targets --exclude oyna-tauri -- -D warnings
```

- **Rust Mac host** (no UI): `cargo run -p oyna-host -- --device-dir <dir> --bind 127.0.0.1`
  with `--mock-stream` for a synthetic desktop; see `crates/host/README.md`.
- **Mac app / viewer**: build with `macos-host/App/build.sh`; the WinUI viewer
  with `windows-app/Oyna.WinUI` (requires Windows + Windows App SDK).
- **Fuzzing**: `cargo +nightly fuzz list` and
  `cargo +nightly fuzz run <target> -- -max_total_time=60`, from `fuzz/`.
- **Test flags**: plaintext and mock flags are loopback-only and require
  `--mock-stream`; there is no plaintext listener in a default build (SEC2).
- **Fixtures**: `docs/verification/` (rig evidence) and
  `crates/oyna-transport/tests/` (protocol vectors).

## Deliverables we expect

1. A finding per issue with severity (CVSS or equivalent), a concrete exploit
   scenario, the affected file/line and a suggested fix.
2. Retest notes after fixes, on the same branch and hardware.
3. A short letter that can be attached to the first public release, listing
   what was reviewed and what was out of scope.

## Logistics

- Source access under NDA; no production keys, no owner devices.
- A test Mac (Apple silicon, macOS 26/27) and a Windows 11 PC with the WinUI
  viewer, plus an iPhone and an Android phone for the mobile clients.
- Timebox: one focused week for items 1–3 and 5, two days for 4/6/7.
- Findings are private until fixed; coordinated disclosure after the public
  release.
