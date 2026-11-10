# Oyna Development & Verification Guide

## Commands

### Rust Workspace
- **Check formatting**: `cargo fmt --all -- --check`
- **Auto-format**: `cargo fmt --all`
- **Lint**: `cargo clippy --workspace --all-targets -- -D warnings`
- **Test**: `cargo test --workspace`

### Native Client & Host Applications
- **Windows (WinUI 3)**: `dotnet build windows-app/Oyna.WinUI.sln`
- **macOS**: `macos-host/build.sh`
- **Android**: Gradle in `android-client/`
- **iOS**: Xcode in `ios-client/`

## Architecture & Code Standards
- Crates under `crates/*` do not depend on platform UI frameworks or windowing runtimes.
- Structured logging using `tracing` macros (`tracing::info!`, `tracing::warn!`, `tracing::error!`).
- Zero ignored `let _ =` on I/O or channels; zero empty `catch {}` blocks.
