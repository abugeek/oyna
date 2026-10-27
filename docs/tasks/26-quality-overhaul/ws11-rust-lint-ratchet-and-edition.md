# WS-11 — Rust Lint Ratchet & Edition 2024

**Branch:** `quality/ws11-rust-ratchet` · **Wave:** 2 · **Needs merged:** WS-02, 04, 05, 06, 07

## Goal

Lock in the Wave 1 gains: a stricter, **deliberately chosen** workspace lint set, no
crate-level lint escapes, a migration to the 2024 edition, and an MSRV. Everything
ends green under `-D warnings`.

## Owns

`[workspace.lints]` and `[workspace.package]` in `Cargo.toml`, every crate's
`Cargo.toml` `[lints]`/`edition`, `rustfmt.toml`, `clippy.toml` (after WS-01 created it),
and any Rust source file that needs a lint fix (Wave 1 is merged, so nobody else is in them).

## What the workspace has today (keep all of it)

```toml
[workspace.lints.rust]
unsafe_code = "deny"
missing_debug_implementations = "warn"
rust_2018_idioms = { level = "warn", priority = -1 }

[workspace.lints.clippy]
all = { level = "deny", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
panic = "deny"
# … (read the full table first)
```

The audit's proposed table would **lower** `unsafe_code` to `warn` and `clippy::all` to
`warn`. Don't do that.

## Steps

1. **Edition 2024**, in one mechanical commit. `cargo fix --edition --workspace
   --all-targets`, then set `edition = "2024"` in `[workspace.package]` and
   `rustfmt.toml`, then `cargo fmt --all`. Review the semantic changes the edition guide
   lists: RPIT lifetime capture, `unsafe extern`, `tail-expr` drop order,
   `if let` temporary scope, and `gen` becoming a reserved keyword. Run the full test suite.
   Add the formatting commit to `.git-blame-ignore-revs`.
2. **Set the MSRV:** `rust-version` in `[workspace.package]` and `msrv` in `clippy.toml`.
   Use the toolchain that CI pins. Check the latest stable at the time, and don't
   chase nightly.
3. **Add lints one per commit.** Fix all violations in the same commit. Proposed set
   (each line gives its reason):

   | Lint | Level | Why |
   | :--- | :--- | :--- |
   | `rust::unsafe_op_in_unsafe_fn` | deny | Makes every unsafe op explicit (it's already a warning in edition 2024; make it deny). |
   | `rust::unused_must_use` | deny | Catches dropped `Result`s, matching the "no ignored `let _ =`" rule. |
   | `clippy::expect_used` | deny | Same reasoning as `unwrap_used`. Allowed in tests via `clippy.toml`. |
   | `clippy::undocumented_unsafe_blocks` | deny | Enforces `// SAFETY:` comments. Remove the remaining crate-level allows. |
   | `clippy::await_holding_lock` | deny | A deadlock hazard in async code. |
   | `clippy::large_futures` | warn | Catches huge futures on hot async paths. |
   | `clippy::indexing_slicing` | warn, **only** in `rfb-protocol`, `orchard-stream`, `orchard-transport`, `pairing` (parser crates). Use a per-crate `[lints]` table that copies the workspace table and adds this. | Parsers should use `.get()`. Everywhere else it's too noisy. |
   | `clippy::cast_possible_truncation`, `cast_sign_loss`, `cast_possible_wrap` | warn in the parser crates | Wire values. Turning these on workspace-wide would mean thousands of fixes in pixel math. |
   | `clippy::dbg_macro`, `todo`, `unimplemented` | deny | These must never ship. |

   **Don't** enable `clippy::nursery` or `clippy::cargo` wholesale. Nursery lints
   change between releases and have false positives. Cherry-pick individual nursery lints
   only if they find real bugs in a trial run (`cargo clippy -- -W clippy::nursery`, and
   read the results).
4. **`disallowed-methods` / `disallowed-types`** in `clippy.toml`:
   - `tokio::sync::mpsc::unbounded_channel`, with the reason "use bounded channels on
     media/control paths (see AGENT_BRIEF §3)". Any remaining legitimate use gets a
     local `#[expect(clippy::disallowed_methods, reason = "…")]`.
   - `std::thread::sleep`, as a **warning only** for async crates, if clippy supports
     per-crate config for it; otherwise skip it.
5. **Use `#[expect]` instead of `#[allow]`** for local lint exceptions. Edition 2024 /
   Rust ≥ 1.81 supports `#[expect(lint, reason = "…")]`, which warns when the exception
   is no longer needed. Convert the existing `#[allow]`s:

   ```bash
   rg -n "#\[allow\(" crates src-tauri
   ```

6. Flip the WS-01 jobs that were made non-blocking because of Rust lint debt
   (`cargo-machete`, `fuzz-smoke`) to blocking. Fix the unused dependencies that
   `cargo machete` finds.

## Verify

```bash
cargo clippy --workspace --all-targets -- -D warnings
```

```bash
cargo test --workspace --exclude orchardpane-tauri
```

```bash
cargo deny check
```

## Done when

- The edition is 2024 and the MSRV is set.
- The lint table above is in place and green.
- `rg "allow\(clippy::undocumented_unsafe_blocks\)"` returns nothing.
- Every `#[allow]` has become `#[expect(…, reason)]`, or is justified.
