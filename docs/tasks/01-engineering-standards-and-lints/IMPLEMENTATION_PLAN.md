# Task 01: Industrial Engineering Standards, Lints, Rules & Architecture

## 1. Objective
Establish industrial-grade code quality enforcement, architectural boundaries, static analysis lints, formatting standards, structured observability, and CI/CD gates across the Rust workspace (`crates/*`, `src-tauri`) and TypeScript/React frontend (`ui/`) before scaling Oyna into a unified cross-platform Remote Desktop & Screen Sharing Host/Client.

---

## 2. Current Gaps Identified in Audit

1. **Zero Workspace Lints (`Cargo.toml`)**:
   - [`Cargo.toml`](../../../Cargo.toml) defines no `[workspace.lints.rust]` or `[workspace.lints.clippy]` sections.
   - Silent error swallowing occurs throughout the codebase:
     - [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (L45, L75, L95, L119, L143, L163) uses `let _ = handle.cmd_tx.send(...).await;` without logging channel closures.
     - [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L63, L66, L71, L76, L81, L104, L116, L126) ignores all write and emit `Result`s via `let _ = ...`.
     - [`ui/src/App.tsx`](../../../ui/src/App.tsx) (L81, L118, L122) and [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (L90, L105, L119, L131, L144, L157) use empty `catch {}` and `.catch(() => {})` blocks.
2. **Uninitialized Telemetry (`tracing` Unused)**:
   - `tracing` and `tracing-subscriber` are listed in [`Cargo.toml`](../../../Cargo.toml) (L22–23), but `tracing_subscriber` is never initialized in [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) and zero `tracing::info!`, `warn!`, `error!`, or `#[tracing::instrument]` spans exist anywhere in the workspace.
3. **Frontend Linting & Type Safety Gaps (`ui/`)**:
   - [`ui/src/App.tsx`](../../../ui/src/App.tsx) uses `invoke<any[]>` (L66) and `invoke<any>` (L89), bypassing TypeScript type checking across the Tauri IPC boundary.
   - [`ui/package.json`](../../../ui/package.json) has no ESLint, Prettier, or shared IPC contract types.
4. **Test Coverage Gaps**:
   - Only 2 basic unit tests exist in the entire workspace ([`crates/rfb-protocol/src/auth.rs`](../../../crates/rfb-protocol/src/auth.rs) L140–168). Neither `decoder.rs`, `mac-input-bridge`, nor `bonjour-discovery` has unit or integration tests.

---

## 3. Target Architecture & Module Boundaries

To support both **Client (Viewer)** and **Host (Server)** modes across **Windows, macOS, and Linux** while maintaining strict separation of concerns, the workspace must follow a layered hexagonal crate architecture:

```mermaid
flowchart TD
    UI["ui/ (React 19 + TypeScript Strict + WebGPU)"]
    TAURI["src-tauri/ (Application Shell, IPC Commands, OS Window Lifecycle)"]
    CORE_TYPES["crates/core (Shared Domain Models, Peer Identity, Telemetry, Config)"]
    DISCOVERY["crates/bonjour-discovery (mDNS + Subnet Prober + Interface Filter)"]
    INPUT["crates/mac-input-bridge -> crates/input-bridge (Cross-OS Keymap, Hooks, Injector)"]
    RFB["crates/rfb-protocol (RFB 3.8 Client & Server, ARD Auth, Encoders & Decoders)"]
    CAPTURE["crates/screen-capture (DXGI / WGC / ScreenCaptureKit / PipeWire)"]
    STREAM["crates/oyna-stream (QUIC/WebRTC Native Low-Latency Transport & Hardware Codecs)"]

    UI <-->|"Typed Binary IPC & Events"| TAURI
    TAURI --> CORE_TYPES
    TAURI --> DISCOVERY
    TAURI --> INPUT
    TAURI --> RFB
    TAURI --> CAPTURE
    TAURI --> STREAM
    DISCOVERY --> CORE_TYPES
    INPUT --> CORE_TYPES
    RFB --> CORE_TYPES
    CAPTURE --> CORE_TYPES
    STREAM --> CORE_TYPES
```

### Architectural Rules
1. **No UI / Tauri Dependencies in Domain Crates**: Crates under `crates/*` must never depend on `tauri`. They expose pure Rust async traits, structs, and channels testable in isolation via `cargo test`.
2. **Zero Silent Failures**: Every `Result` must either be propagated with `?`, handled with explicit recovery logic, or logged at `tracing::warn!` / `tracing::error!` with structured context (`peer_id`, `host`, `error`).
3. **No `unwrap()` or `expect()` in Production Paths**: Enforced via Clippy lints (`clippy::unwrap_used = "deny"` in library crates; test modules may explicitly `#[allow(clippy::unwrap_used)]`).
4. **Scoped `unsafe` Only for OS FFI**: `unsafe_code = "forbid"` in all protocol, discovery, and core crates. Only OS FFI modules (Windows `WH_KEYBOARD_LL` / `SendInput` / DXGI, macOS `CGEventPost`) may enable `#[allow(unsafe_code)]` with mandatory `// SAFETY:` comments (`clippy::undocumented_unsafe_blocks = "deny"`).
5. **Single Source of Truth for IPC Types**: Define shared TypeScript interfaces in `ui/src/types/ipc.ts` matching Rust `serde` structs exactly (or generate via `ts-rs` / `specta`), forbidding `any` across `invoke<T>()` and `listen<T>()`.

---

## 4. Step-by-Step Implementation Plan

### Step 1: Configure Workspace-Wide Rust Lints in `Cargo.toml`
Update [`Cargo.toml`](../../../Cargo.toml) to define strict `[workspace.lints.rust]` and `[workspace.lints.clippy]` tables and inherit them in every member crate (`[lints] workspace = true`):

```toml
[workspace.lints.rust]
unsafe_code = "deny"
missing_debug_implementations = "warn"
rust_2018_idioms = { level = "warn", priority = -1 }
unreachable_pub = "warn"
unused_must_use = "deny"

[workspace.lints.clippy]
all = { level = "deny", priority = -1 }
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
expect_used = "warn"
panic = "deny"
todo = "warn"
unimplemented = "deny"
dbg_macro = "deny"
undocumented_unsafe_blocks = "deny"
cast_possible_truncation = "allow"
module_name_repetitions = "allow"
must_use_candidate = "allow"
```

In each crate's `Cargo.toml` (`crates/rfb-protocol/Cargo.toml`, `crates/mac-input-bridge/Cargo.toml`, `crates/bonjour-discovery/Cargo.toml`, `src-tauri/Cargo.toml`), append:
```toml
[lints]
workspace = true
```

### Step 2: Add `rustfmt.toml` and `deny.toml`
1. Create `rustfmt.toml` at workspace root:
   ```toml
   edition = "2021"
   max_width = 100
   use_field_init_shorthand = true
   use_try_shorthand = true
   ```
2. Create `deny.toml` (for `cargo-deny`) to audit licenses, advisories, and duplicate dependencies.

### Step 3: Initialize Structured Telemetry (`tracing`)
1. In [`src-tauri/Cargo.toml`](../../../src-tauri/Cargo.toml), add `tracing-subscriber = { workspace = true, features = ["env-filter", "fmt"] }`.
2. In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs), initialize `tracing_subscriber` at the start of `main()`:
   ```rust
   tracing_subscriber::fmt()
       .with_env_filter(
           tracing_subscriber::EnvFilter::try_from_default_env()
               .unwrap_or_else(|_| "oyna=debug,info".into()),
       )
       .with_target(true)
       .init();
   ```
3. Replace all `let _ = ...` ignored results in `src-tauri/src/main.rs` and `src-tauri/src/session.rs` with structured logging (`if let Err(e) = ... { tracing::warn!(%peer_id, error = %e, "..."); }`).

### Step 4: Enforce Strict TypeScript & ESLint in `ui/`
1. Create `ui/src/types/ipc.ts` containing strict interfaces for all Tauri commands and event payloads (`PeerDevice`, `DiscoveredPeer`, `ServerInit`, `FrameBatchPayload`, `CursorUpdatePayload`, `ClipboardPayload`, `PeerConnectionStateEvent`), eliminating all `any` types in `App.tsx`, `ConnectModal.tsx`, and `MacViewport.tsx`.
2. Update [`ui/tsconfig.json`](../../../ui/tsconfig.json) to enforce:
   - `"strict": true`
   - `"noImplicitAny": true`
   - `"noUnusedLocals": true`
   - `"noUnusedParameters": true`
   - `"noFallthroughCasesInSwitch": true`
   - `"noUncheckedIndexedAccess": true`
3. Add ESLint v9 (`eslint.config.js`) with `@typescript-eslint/strict-type-checked` and `eslint-plugin-react-hooks`, plus `"lint": "eslint src --max-warnings 0"` and `"typecheck": "tsc --noEmit"` scripts in [`ui/package.json`](../../../ui/package.json).

### Step 5: Create AI Coding Rules File (`.agent/rules/engineering-standards.md` or `CLAUDE.md`)
Create a repository-level engineering rules file documenting:
- Crate dependency rules and module boundaries.
- Error handling & telemetry conventions.
- Mandatory test coverage requirements for protocol decoders, input translation, and discovery deduplication.
- Pre-commit verification commands.

### Step 6: Upgrade CI Pipeline (`.github/workflows/release.yml` & `.github/workflows/ci.yml`)
Add `.github/workflows/ci.yml` running on every push and pull request:
1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo test --workspace --exclude oyna-tauri`
4. `cd ui && npm ci && npm run typecheck && npm run lint && npm run build`

---

## 5. Verification & Acceptance Criteria
- [ ] `cargo fmt --all -- --check` exits with `0`.
- [ ] `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` exits with `0`.
- [ ] `cd ui && npm run typecheck && npm run lint` exits with `0` and zero `any` types remain in `ui/src/`.
- [ ] All ignored `let _ =` and empty `catch {}` blocks are replaced with structured `tracing` logs or UI error states.
