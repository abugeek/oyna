We're starting Phase 0 of Oyna (the code and repo still say OrchardPane; the
rename to Oyna comes later, after trademark checks; don't rename anything now).
Repo: D:\projects\rust\orchardpane (Windows 11, Rust workspace + Tauri v2 +
native Swift/Kotlin clients).

## Read first, in this order
1. CLAUDE.md (commands, code standards: tracing macros, no ignored `let _ =` on
   I/O, crates/* never depend on tauri, strict IPC typing).
2. docs/vision.md, docs/architecture.md, docs/roadmap.md (agreed product and
   architecture).
3. docs/design/phase-0-core-and-trust.md: the APPROVED design for this phase,
   including its "Decisions" list. Follow it; if something in it turns out to
   be wrong or impossible, stop and tell me before deviating.
4. Existing code it replaces: crates/pairing/src/lib.rs (long-code pinned TLS +
   the unsafe PIN mode), crates/orchard-transport/src/crypto.rs (media keys,
   per-session nonce), docs/design/opv2-session-keys.md.

## What Phase 0 is
A new shared Rust core crate (`crates/core`, package `orchardpane-core`) that
answers "who is this device, do I trust it, what may it do":
- Ed25519 device identity; private keys only via a `KeyStore` trait the native
  app implements (Keychain / Android Keystore / Windows CNG-TPM or DPAPI).
- Pairing by **commitment-based numeric comparison** (commit → respond →
  reveal, X25519 + SHA-256/HKDF from `ring`, transcript bound to both identity
  keys and the TLS exporter) → 6 digits + emblem seed. Compare by default, type
  as fallback. 2-minute offers, 30 s lockout after 5 rejections. **No PAKE.**
- Trust store with signed introductions, revocation (monotonic counters),
  per-device permissions (view/control/clipboard/files), introduced devices
  inherit permissions with a notice + Undo, unlock required to add a device.
- Headless hosts join via any group device with a screen; direct requests are
  approved from the owner's other devices (signed approvals).
- Room trust for classroom panels: one-to-one, no introductions, receive +
  touch-back only.
- Mutual TLS 1.3 sessions bound to identity keys; per-session media keys from
  the TLS exporter.
- Long-code pairings auto-upgrade; **PIN pairing is removed** everywhere (it is
  duplicated in crates/pairing, crates/windows-host/src/host.rs,
  android-client/.../PairingKey.kt, macos-host/.../PairingIdentity.swift and
  Server.swift, apple-client-core/.../PairingCode.swift).
- A UniFFI layer for the native apps (Swift/Kotlin now; C# via
  uniffi-bindgen-cs later).

## How to work
- Plan the work as milestones and show me the plan before coding. Suggested
  order: (1) crate skeleton + identity + KeyStore trait; (2) pairing state
  machine, sans-IO, with test vectors incl. emblem seed; (3) trust store,
  introductions, revocation, room trust, headless approvals; (4) mutual-TLS
  sessions + exporter media keys wired into orchard-transport; (5) migration +
  removing PIN mode on every platform, rewriting the affected tests; (6) UniFFI
  bindings; (7) end-to-end on the Windows host + desktop viewer, then Android
  and macOS.
- Small reviewed steps; stop after each milestone and summarise what changed
  and what was verified. Prefer pure, testable code; no new crypto primitives
  beyond `ring` (and what rustls/rcgen already use) without asking me.
- Verify with: cargo fmt --all -- --check; cargo clippy --workspace
  --all-targets -- -D warnings; cargo test --workspace --exclude
  orchardpane-tauri; npm run check:ipc when IPC changes.
- Commit only when I ask. The working tree has a lot of my uncommitted work
  (UI, Android, iOS, icons, brand): never revert or overwrite it; ask me first
  whether to commit it before you start.

## Real-device rig (when needed)
- Mac mini at 192.168.1.3, ssh abugeek@ (default key works). Don't touch
  ~/projects/orchardpane; use a fresh folder per job (copy the tracked working
  tree with git ls-files | tar, strip CRLF). Xcode 27.2; simulator iPhone 18 Pro
  97C8D60E-4E2D-4678-A96A-9D4B0F512D12. iOS UI tests: docs/ios-client/test-mock.sh
  (its apple-client-core step currently fails, see roadmap "Known issues").
- Honor phone is on this PC's USB (adb in %LOCALAPPDATA%\Android\Sdk).
- Codesigning over ssh needs a one-shot `launchctl submit` job; signing work is
  otherwise deferred until near release.

## Known issues to keep in mind (docs/roadmap.md)
- apple-client-core test `pairingRequiresFullEntropyKey` fails because PIN
  pairing accepts 6 digits; Phase 0 rewrites it.
- Six iOS UI video tests wait for `decodedFrames`, shown only with
  `--diagnostics`; unrelated to Phase 0.
