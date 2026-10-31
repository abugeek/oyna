#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

if ! command -v swift >/dev/null 2>&1; then
  echo "swift not found. Install Xcode Command Line Tools: xcode-select --install" >&2
  exit 1
fi

if [ -f "$HOME/.cargo/env" ]; then
  # rustup installs Cargo outside the non-interactive SSH PATH.
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y" >&2
  exit 1
fi

cargo build -p orchardpane-transport --release --manifest-path ../Cargo.toml
cargo build -p orchardpane-core-ffi --release --manifest-path ../Cargo.toml

# Generated UniFFI sources are not committed. Put them where Package.swift
# expects them before SwiftPM loads the package.
GEN=../target/uniffi-swift
rm -rf "$GEN"
mkdir -p "$GEN" \
  ../apple-client-core/Sources/OrchardStreamCore/Generated \
  ../apple-client-core/Sources/CCoreFfi/include
cargo run -q --manifest-path ../Cargo.toml -p orchardpane-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library ../target/release/liborchardpane_core_ffi.dylib \
  --language swift --out-dir "$GEN" --no-format
cp "$GEN/orchardpane_core_ffi.swift" ../apple-client-core/Sources/OrchardStreamCore/Generated/
cp "$GEN/orchardpane_core_ffiFFI.h" ../apple-client-core/Sources/CCoreFfi/include/

swift build -c release

BIN="$(pwd)/.build/release/orchardpane-host"

# macOS keys Screen Recording permission to the binary's code signature. An
# ad-hoc signature changes on every build, so each rebuild silently loses the
# grant (SCStreamErrorDomain -3801). Signing with a stable identity, e.g.
#   ORCHARD_CODESIGN_IDENTITY="Apple Development: you@example.com (TEAMID)"
# keeps one grant valid across rebuilds.
if [ -n "${ORCHARD_CODESIGN_IDENTITY:-}" ]; then
  codesign --force --sign "$ORCHARD_CODESIGN_IDENTITY" --identifier dev.orchardpane.host "$BIN"
fi
echo
echo "built: $BIN"
echo
echo "next:"
echo "  $BIN --list-displays"
echo "  $BIN --selftest --seconds 5"
echo "  $BIN --port 5901 --bitrate 20000"
