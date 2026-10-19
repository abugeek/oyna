# OrchardPane Development & Verification Guide

## Commands

### Rust Workspace
- **Check formatting**: `cargo fmt --all -- --check`
- **Auto-format**: `cargo fmt --all`
- **Lint**: `cargo clippy --workspace --all-targets -- -D warnings`
- **Test**: `cargo test --workspace --exclude orchardpane-tauri`

### Frontend UI (`ui/`)
- **Typecheck**: `npm --prefix ui run typecheck`
- **Lint**: `npm --prefix ui run lint`
- **Build**: `npm --prefix ui run build`

### Desktop App (Tauri v2)
- **Run dev desktop window**: `npm run tauri:dev` (works from root or `ui/`)
- **Package installer/binary**: `npm run tauri:build`

## Architecture & Code Standards
- Crates under `crates/*` do not depend on `tauri`.
- All Tauri IPC commands and events must have strict types in `ui/src/types/ipc.ts`.
- No `any` in TypeScript code.
- Structured logging using `tracing` macros (`tracing::info!`, `tracing::warn!`, `tracing::error!`).
- Zero ignored `let _ =` on I/O or channels; zero empty `catch {}` blocks.
