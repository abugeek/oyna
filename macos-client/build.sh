#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

cargo build -p orchardpane-core-ffi --release --manifest-path ../Cargo.toml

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
echo "built: $(pwd)/.build/release/OrchardNativeClient"
