#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios 2>/dev/null || true
cargo build -p orchardpane-transport --release --target aarch64-apple-ios
cargo build -p orchardpane-transport --release --target aarch64-apple-ios-sim
cargo build -p orchardpane-transport --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/transport/iphoneos docs/ios-client/.build/transport/iphonesimulator
cp target/aarch64-apple-ios/release/liborchardpane_transport.a docs/ios-client/.build/transport/iphoneos/
lipo -create target/aarch64-apple-ios-sim/release/liborchardpane_transport.a \
  target/x86_64-apple-ios/release/liborchardpane_transport.a \
  -output docs/ios-client/.build/transport/iphonesimulator/liborchardpane_transport.a

# The shared core: a device slice and a simulator slice, plus the Swift
# bindings and the C header the package imports.
cargo build -p orchardpane-core-ffi --release --target aarch64-apple-ios
cargo build -p orchardpane-core-ffi --release --target aarch64-apple-ios-sim
cargo build -p orchardpane-core-ffi --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/core/iphoneos docs/ios-client/.build/core/iphonesimulator
cp target/aarch64-apple-ios/release/liborchardpane_core_ffi.a \
  docs/ios-client/.build/core/iphoneos/
lipo -create target/aarch64-apple-ios-sim/release/liborchardpane_core_ffi.a \
  target/x86_64-apple-ios/release/liborchardpane_core_ffi.a \
  -output docs/ios-client/.build/core/iphonesimulator/liborchardpane_core_ffi.a

cargo build -p orchardpane-core-ffi --release
GEN=target/uniffi-swift
rm -rf "$GEN"
mkdir -p "$GEN" apple-client-core/Sources/OrchardStreamCore/Generated apple-client-core/Sources/CCoreFfi/include
cargo run -q -p orchardpane-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/release/liborchardpane_core_ffi.dylib \
  --language swift --out-dir "$GEN" --no-format
cp "$GEN/orchardpane_core_ffi.swift" apple-client-core/Sources/OrchardStreamCore/Generated/
cp "$GEN/orchardpane_core_ffiFFI.h" apple-client-core/Sources/CCoreFfi/include/
