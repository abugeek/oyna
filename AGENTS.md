# Oyna Verification Commands

- Rust format: `cargo fmt --all -- --check`
- Rust lint: `cargo clippy --workspace --all-targets -- -D warnings`
- Rust tests: `cargo test --workspace`
- Transport benchmarks:
  - `cargo bench -p oyna-transport --bench fragment -- --quick`
  - `cargo bench -p oyna-transport --bench latency -- --quick`
- Repo invariants: `python3 scripts/check-repo-invariants.py` (and `--selftest`)
- Log secrets: `python3 scripts/check-log-secrets.py`
- Rig data redactor: `python3 scripts/redact-rig-data.py --selftest`
- Design tokens: `python3 tools/design/check_tokens.py` (shared values in `assets/brand/oyna/tokens/oyna-ui.tokens.json`)
- Windows strings: `python3 scripts/check-resw.py` (the four `Strings/<lang>/Resources.resw` files)
- Windows tests: `dotnet test windows-app/Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj`
- Windows build: `dotnet build windows-app/Oyna.WinUI.sln`
- Apple core tests: `swift test --package-path apple-client-core`
- macOS build: `macos-host/build.sh` (keep LF line endings per `.gitattributes`)
- Android: Gradle in `android-client/`
- iOS: Xcode in `ios-client/`

## Non-Negotiable Architectural & Security Invariants

- **Strict crate layering**: `protocol`, `stream-policy`, `core`, `oyna-transport`, and `pairing` never depend on `host`, `viewer`, or FFI crates; no `crates/*` crate depends on UI/windowing frameworks.
- **No silent plaintext downgrade**: `Auth::Device` fails closed and never falls back to `connect_plain`.
- **Permission monotonicity**: `view_only` and `ONE_OFF_CONTROL_DELAY` are hard ceilings; client-declared `HELLO_FLAG_CONTROLLER_ONLY` may only narrow control to pads, never escalate.
- **No unsolicited tier promotion**: `TYPE_TIER_UPGRADE_ACCEPT` must never promote a peer without a matching host-initiated request nonce.
- **Bounded untrusted allocations**: Wire decoders validate lengths/counts before `Vec::with_capacity` or `.to_vec()`; `FrameAssembler` caps FEC groups per frame and cached Reed-Solomon decoders.
