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
- **Test**: `npm --prefix ui run test`
- **Format check**: `npm --prefix ui run format:check` (fix with `npm --prefix ui run format`)

### Native clients
- **Swift** (`apple-client-core/`, `macos-client/`, `macos-host/`): `swift test` / `swift build`; format with `swift format -i --configuration .swift-format <files>`
- **Android** (`android-client/`): `bash gradlew testDebugUnitTest lint detekt`
- **Protocol vectors**: `cargo test -p orchardpane-transport --test opv1_vectors` (corpus `tests/conformance/opv1-vectors.json`; regenerate with `cargo run -p orchardpane-transport --example gen_opv1_vectors`)
- **Latency**: see `docs/design/latency-budget.md` and `docs/verification/latency-runbook.md`

### IPC consistency
- **Check UI command table against Rust**: `npm run check:ipc` (also runs in CI)

### Desktop App (Tauri v2)
- **Run dev desktop window**: `npm run tauri:dev` (works from root or `ui/`)
- **Package installer/binary**: `npm run tauri:build`

## Architecture & Code Standards
- Crates under `crates/*` do not depend on `tauri`.
- All Tauri IPC commands and events must have strict types in `ui/src/types/ipc.ts`: add a new command to `IpcCommands` (camelCase arguments, no `State`/`AppHandle`/`Window` parameters) and a new event to `IpcEvents`, and call them only through `ipc()` / `onIpcEvent()` from `ui/src/lib/ipc.ts`. `npm run check:ipc` fails when the table and the Rust signatures disagree.
- Fire-and-forget IPC calls use `.catch(warnOnReject("name"))`, never an empty catch.
- No `any` in TypeScript code.
- Structured logging using `tracing` macros (`tracing::info!`, `tracing::warn!`, `tracing::error!`).
- Zero ignored `let _ =` on I/O or channels; zero empty `catch {}` blocks.
