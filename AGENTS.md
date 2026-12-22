# Oyna Verification Commands

Run applicable platform checks. For shared crates, wire formats, FFI or security invariants, include affected dependents. Benchmark transport performance changes. Report unavailable platform checks. Preserve all required CI checks.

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

## Symbol lookups

Read known files directly. For unfamiliar symbols, start from the project
root with one batch, e.g. `./scripts/codegraph gather frame_checksum`.
Pass up to five related names, quoted strings or `path:10-30` ranges.
It samples live implementations, uses and tests. The CLI works without MCP.

- Use `path:line:column` (1-based) to resolve one reference. Language
  servers are automatic when needed. Use `--no-lsp` for speed or `--lsp`
  to request semantic lookup.
- Batch missing context in one follow-up. If results are incomplete or
  unavailable, use scoped `rg`. Verify all references for renames or removal.
- Run `./scripts/codegraph sync` after source edits outside MCP. Only a
  new checkout needs `./scripts/codegraph init` (Node, npm, sh). Gather
  needs Python 3.10+ and rg. Keep `focus` for brief caller lists and
  `codegraph_explore` for broader questions.

Check Rust traits, generated bindings and native FFI boundaries in source.
