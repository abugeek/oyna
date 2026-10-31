# ADR 0004: Rust Edition 2024 Migration and Workspace Lint Ratchet

## Status

Accepted and implemented in WS-11 (edition 2024, `rust-version = "1.90"`, the lint ratchet below, `unbounded_channel` disallowed). The Context section describes the state before WS-11.

## Context

`Cargo.toml` currently declares `edition = "2021"` with no `rust-version` (MSRV), and `clippy.toml` contains an empty `disallowed-methods = []` list (`clippy.toml` line 6). While `[workspace.lints]` in `Cargo.toml` already denies `unsafe_code`, `clippy::all`, `clippy::unwrap_used`, `clippy::panic`, and `clippy::undocumented_unsafe_blocks`:
- `clippy::expect_used` and `clippy::todo` remain at `"warn"`, and `clippy::cast_possible_truncation` is `"allow"` workspace-wide.
- Crate-level `#![allow(clippy::undocumented_unsafe_blocks)]` overrides still exist in `src-tauri/src/native_video.rs` and `src-tauri/src/native_video_windows.rs` (WS-05 removed the overrides from `crates/windows-host` and `crates/screen-capture`).
- Without `disallowed-methods` populated in `clippy.toml`, new calls to `tokio::sync::mpsc::unbounded_channel` (banned by ADR 0002) are not caught at compile time.
- The external quality audit proposed a replacement `[workspace.lints]` table that would **downgrade** `unsafe_code` and `clippy::all` from `deny` to `warn` and enable `clippy::nursery` and `clippy::cargo` wholesale (`docs/tasks/26-quality-overhaul/TIPS.md` §1).

## Decision

In `WS-11`, we will migrate the workspace to **Rust Edition 2024** and ratchet lints monotonically without weakening any existing `deny` rule:

1. **Edition 2024 & Explicit MSRV:** Run `cargo fix --edition` across all workspace members, set `edition = "2024"` and `rust-version = "<ci-rustc-version>"` in `[workspace.package]` (`Cargo.toml`), and set `msrv` in `clippy.toml` to match.
2. **Monotonic Workspace Lint Promotion (`Cargo.toml`):**
   - Keep `rust::unsafe_code = "deny"` and `clippy::all = "deny"`.
   - Promote `rust::unsafe_op_in_unsafe_fn`, `rust::unused_must_use`, `clippy::expect_used`, `clippy::undocumented_unsafe_blocks`, `clippy::await_holding_lock`, `clippy::dbg_macro`, `clippy::todo`, and `clippy::unimplemented` to `"deny"` (with `allow-unwrap-in-tests = true`, `allow-expect-in-tests = true`, and `allow-dbg-in-tests = true` in `clippy.toml`).
   - Enable `clippy::large_futures = "warn"` workspace-wide.
3. **Parser-Crate Cast & Indexing Lints:** Rather than enabling noisy cast lints across pixel-processing crates, add per-crate `[lints]` tables in the four network/wire parser crates (`crates/rfb-protocol`, `crates/orchard-stream`, `crates/orchard-transport`, `crates/pairing`) setting `clippy::indexing_slicing = "warn"`, `clippy::cast_possible_truncation = "warn"`, `clippy::cast_sign_loss = "warn"`, and `clippy::cast_possible_wrap = "warn"`.
4. **Enforce Channel Policy in `clippy.toml`:** Populate `disallowed-methods` in `clippy.toml` with `tokio::sync::mpsc::unbounded_channel` and reason `"use bounded mpsc::channel(N) with an explicit full-channel policy"`.
5. **Replace `#[allow]` with `#[expect]`:** Convert remaining narrow local `#[allow(clippy::...)]` suppressions to `#[expect(clippy::..., reason = "...")]` so stale suppressions warn automatically when fixed.

### Open Items (To Be Resolved During `WS-11`)

- Resolved: `rust-version = "1.90"`, the highest `rust_version` declared by a resolved dependency (`tauri 2.12`, `tray-icon 0.25`); CI still builds with `stable` and has no MSRV job yet.
- Whether `std::thread::sleep` can be scoped via `clippy.toml` `disallowed-methods` without firing on legitimate dedicated OS threads (e.g., `crates/screen-capture`), or skipped per `ws11-rust-lint-ratchet-and-edition.md` §4.
- Which individual `clippy::nursery` lints (if any) pass a low-noise trial run (`TIPS.md` §1).
- Documenting the remaining `unsafe` blocks in `src-tauri/src/native_video*.rs` (`WS-07`/`WS-11`) and switching the `cargo-machete` and `fuzz-smoke` CI jobs in `.github/workflows/ci.yml` from advisory to blocking.

## Consequences

- **Positive:** Mechanically locks in the Wave 1 security and reliability invariants (`unwrap`/`expect`-free production code, bounded channels, checked wire casts, and documented `unsafe` invariants).
- **Negative:** Edition 2024 updates `unsafe extern` syntax, temporary lifetime rules in `if let` / tail expressions, and `impl Trait` lifetime capture rules, requiring a dedicated migration commit.

## Alternatives

- **Adopt the external audit's lint table verbatim:** Rejected; it weakens `unsafe_code` and `clippy::all` from `deny` to `warn` and enables `clippy::nursery` and `clippy::cargo` wholesale, producing hundreds of false positives (`TIPS.md` §1).
- **Enable `cast_possible_truncation` as `deny` workspace-wide:** Rejected; triggers ~150 warnings in intentional pixel/coordinate arithmetic outside wire parsers.
