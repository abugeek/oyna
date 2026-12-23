#!/usr/bin/env bash
# Builds the Rust half for the simulator: the OYN2 transport library, the
# device-TLS core, and the UniFFI Swift bindings the shared package imports.
# Output lands in .build/{transport,core}/iphonesimulator so project.yml's
# LIBRARY_SEARCH_PATHS finds it.
set -euo pipefail
cd "$(dirname "$0")/.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios 2>/dev/null || true
cargo build -p oyna-transport --release --target aarch64-apple-ios
cargo build -p oyna-transport --release --target aarch64-apple-ios-sim
cargo build -p oyna-transport --release --target x86_64-apple-ios
mkdir -p ios-client/.build/transport/iphoneos ios-client/.build/transport/iphonesimulator
cp target/aarch64-apple-ios/release/liboyna_transport.a ios-client/.build/transport/iphoneos/
# lipo refuses to overwrite, and the simulator archive is the one file this
# script rewrites on every run, so a rebuild after the first one fails unless
# the previous output is removed first.
rm -f ios-client/.build/transport/iphonesimulator/liboyna_transport.a
lipo -create target/aarch64-apple-ios-sim/release/liboyna_transport.a \
  target/x86_64-apple-ios/release/liboyna_transport.a \
  -output ios-client/.build/transport/iphonesimulator/liboyna_transport.a

# The shared core: a device slice and a simulator slice, plus the Swift
# bindings and the C header the package imports.
cargo build -p oyna-core-ffi --release --target aarch64-apple-ios
cargo build -p oyna-core-ffi --release --target aarch64-apple-ios-sim
cargo build -p oyna-core-ffi --release --target x86_64-apple-ios
mkdir -p ios-client/.build/core/iphoneos ios-client/.build/core/iphonesimulator
cp target/aarch64-apple-ios/release/liboyna_core_ffi.a \
  ios-client/.build/core/iphoneos/
rm -f ios-client/.build/core/iphonesimulator/liboyna_core_ffi.a
lipo -create target/aarch64-apple-ios-sim/release/liboyna_core_ffi.a \
  target/x86_64-apple-ios/release/liboyna_core_ffi.a \
  -output ios-client/.build/core/iphonesimulator/liboyna_core_ffi.a

cargo build -p oyna-core-ffi --release
GEN=target/uniffi-swift
rm -rf "$GEN"
mkdir -p "$GEN" apple-client-core/Sources/OynaStreamCore/Generated apple-client-core/Sources/CCoreFfi/include
cargo run -q -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/release/liboyna_core_ffi.dylib \
  --language swift --out-dir "$GEN" --no-format
cp "$GEN/oyna_core_ffi.swift" apple-client-core/Sources/OynaStreamCore/Generated/
cp "$GEN/oyna_core_ffiFFI.h" apple-client-core/Sources/CCoreFfi/include/

# The shared viewer logic: the controller mapping, the on-screen gamepad layout
# and the Desk/Game rule table. A second archive rather than a bigger core,
# because the identity and pairing surface does not need any of it.
cargo build -p oyna-viewer-ffi --release --target aarch64-apple-ios
cargo build -p oyna-viewer-ffi --release --target aarch64-apple-ios-sim
cargo build -p oyna-viewer-ffi --release --target x86_64-apple-ios
mkdir -p ios-client/.build/viewer/iphoneos ios-client/.build/viewer/iphonesimulator
cp target/aarch64-apple-ios/release/liboyna_viewer_ffi.a \
  ios-client/.build/viewer/iphoneos/
rm -f ios-client/.build/viewer/iphonesimulator/liboyna_viewer_ffi.a
lipo -create target/aarch64-apple-ios-sim/release/liboyna_viewer_ffi.a \
  target/x86_64-apple-ios/release/liboyna_viewer_ffi.a \
  -output ios-client/.build/viewer/iphonesimulator/liboyna_viewer_ffi.a

cargo build -p oyna-viewer-ffi --release
VIEWERGEN=target/uniffi-swift/viewer-ffi
mkdir -p "$VIEWERGEN" apple-client-core/Sources/CViewerFfi/include
cargo run -q -p oyna-viewer-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/release/liboyna_viewer_ffi.dylib \
  --language swift --out-dir "$VIEWERGEN" --no-format
cp "$VIEWERGEN/oyna_viewer_ffi.swift" apple-client-core/Sources/OynaStreamCore/Generated/
cp "$VIEWERGEN/oyna_viewer_ffiFFI.h" apple-client-core/Sources/CViewerFfi/include/
cp "$VIEWERGEN/oyna_viewer_ffiFFI.modulemap" \
  apple-client-core/Sources/CViewerFfi/include/module.modulemap

# Sharing this screen: the host engine. Its bindings are the app's own, as the
# Mac shares through another crate.
cargo build -p oyna-phone-host-ffi --release --target aarch64-apple-ios \
  --target aarch64-apple-ios-sim --target x86_64-apple-ios
PHONE=ios-client/.build/phone-host
mkdir -p "$PHONE/iphoneos" "$PHONE/iphonesimulator" "$PHONE/include" ios-client/Sources/Share/Generated
cp target/aarch64-apple-ios/release/liboyna_phone_host_ffi.a "$PHONE/iphoneos/"
rm -f "$PHONE/iphonesimulator/liboyna_phone_host_ffi.a"
lipo -create target/aarch64-apple-ios-sim/release/liboyna_phone_host_ffi.a \
  target/x86_64-apple-ios/release/liboyna_phone_host_ffi.a \
  -output "$PHONE/iphonesimulator/liboyna_phone_host_ffi.a"

cargo build -p oyna-phone-host-ffi --release
PHONEGEN=target/uniffi-swift/phone-host-ffi
mkdir -p "$PHONEGEN"
cargo run -q -p oyna-phone-host-ffi --features bindgen --bin phone-host-bindgen -- \
  generate --library target/release/liboyna_phone_host_ffi.dylib \
  --language swift --out-dir "$PHONEGEN" --no-format
cp "$PHONEGEN/oyna_phone_host_ffi.swift" ios-client/Sources/Share/Generated/
cp "$PHONEGEN/oyna_phone_host_ffiFFI.h" "$PHONE/include/"
cp "$PHONEGEN/oyna_phone_host_ffiFFI.modulemap" "$PHONE/include/module.modulemap"
