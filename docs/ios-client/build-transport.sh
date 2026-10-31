#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios 2>/dev/null || true
cargo build -p oyna-transport --release --target aarch64-apple-ios
cargo build -p oyna-transport --release --target aarch64-apple-ios-sim
cargo build -p oyna-transport --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/transport/iphoneos docs/ios-client/.build/transport/iphonesimulator
cp target/aarch64-apple-ios/release/liboyna_transport.a docs/ios-client/.build/transport/iphoneos/
# lipo refuses to overwrite, and the simulator archive is the one file this
# script rewrites on every run, so a rebuild after the first one fails unless
# the previous output is removed first.
rm -f docs/ios-client/.build/transport/iphonesimulator/liboyna_transport.a
lipo -create target/aarch64-apple-ios-sim/release/liboyna_transport.a \
  target/x86_64-apple-ios/release/liboyna_transport.a \
  -output docs/ios-client/.build/transport/iphonesimulator/liboyna_transport.a

# The shared core: a device slice and a simulator slice, plus the Swift
# bindings and the C header the package imports.
cargo build -p oyna-core-ffi --release --target aarch64-apple-ios
cargo build -p oyna-core-ffi --release --target aarch64-apple-ios-sim
cargo build -p oyna-core-ffi --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/core/iphoneos docs/ios-client/.build/core/iphonesimulator
cp target/aarch64-apple-ios/release/liboyna_core_ffi.a \
  docs/ios-client/.build/core/iphoneos/
rm -f docs/ios-client/.build/core/iphonesimulator/liboyna_core_ffi.a
lipo -create target/aarch64-apple-ios-sim/release/liboyna_core_ffi.a \
  target/x86_64-apple-ios/release/liboyna_core_ffi.a \
  -output docs/ios-client/.build/core/iphonesimulator/liboyna_core_ffi.a

cargo build -p oyna-core-ffi --release
GEN=target/uniffi-swift
rm -rf "$GEN"
mkdir -p "$GEN" apple-client-core/Sources/OynaStreamCore/Generated apple-client-core/Sources/CCoreFfi/include
cargo run -q -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/release/liboyna_core_ffi.dylib \
  --language swift --out-dir "$GEN" --no-format
cp "$GEN/oyna_core_ffi.swift" apple-client-core/Sources/OynaStreamCore/Generated/
cp "$GEN/oyna_core_ffiFFI.h" apple-client-core/Sources/CCoreFfi/include/
