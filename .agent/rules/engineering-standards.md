# Oyna Engineering Standards & Architecture Rules

## 1. Crate Dependency Rules & Layering Boundaries
1. **Hexagonal Architecture**:
   - `crates/core` / domain crates MUST NOT depend on platform UI frameworks or windowing runtimes.
   - All networking, decoding, input conversion, and discovery logic must be testable via standard `cargo test` without a windowing runtime.
2. **FFI Contracts**:
   - All FFI interfaces (`crates/*-ffi`) must have pinned layouts, strict UniFFI or C-ABI signatures, and boundary unit tests.

## 2. Error Handling & Structured Telemetry
1. **No Silent Error Swallowing**:
   - Never use empty `catch {}` blocks or ignored `let _ = ...` on critical results.
   - Channel sends, socket I/O, and event emissions must be either propagated via `?` or logged with `tracing::warn!` / `tracing::error!` with structured parameters (`%peer_id`, `%host`, `error = %e`).
2. **Zero `unwrap()` in Production Code**:
   - `unwrap()` is forbidden in library crates (`clippy::unwrap_used = "deny"`).
   - Use `Result` and `Option` combinators, `?`, or explicit fallback handling.

## 3. Mandatory Testing Standards
1. **OynaStream Protocol & Codecs**:
   - Packet framing, FEC recovery, and codec negotiation must have unit test coverage verifying boundary conditions and loss recovery.
2. **Input Bridge**:
   - Modifier swaps, keycode translation, and gesture sequences must be verified via unit tests in `mac-input-bridge`.
3. **Discovery & Deduplication**:
   - Network address filtering, loopback guards, and mDNS/IPv4 deduplication logic must have regression tests.

## 4. Quality Gates & Verification Commands
Before submitting any changes, all of the following commands must succeed with exit code `0`:
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
