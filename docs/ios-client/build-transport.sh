#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
cargo build -p orchardpane-transport --release --target aarch64-apple-ios
cargo build -p orchardpane-transport --release --target aarch64-apple-ios-sim
cargo build -p orchardpane-transport --release --target x86_64-apple-ios
# Pairing v2 (WS-03b): the PAKE lives in Rust, so the app links its staticlib too.
cargo build -p orchardpane-pairing --features ffi --release --target aarch64-apple-ios
cargo build -p orchardpane-pairing --features ffi --release --target aarch64-apple-ios-sim
cargo build -p orchardpane-pairing --features ffi --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/transport/iphoneos docs/ios-client/.build/transport/iphonesimulator
cp target/aarch64-apple-ios/release/liborchardpane_transport.a docs/ios-client/.build/transport/iphoneos/
cp target/aarch64-apple-ios/release/liborchardpane_pairing.a docs/ios-client/.build/transport/iphoneos/
lipo -create target/aarch64-apple-ios-sim/release/liborchardpane_transport.a \
  target/x86_64-apple-ios/release/liborchardpane_transport.a \
  -output docs/ios-client/.build/transport/iphonesimulator/liborchardpane_transport.a
lipo -create target/aarch64-apple-ios-sim/release/liborchardpane_pairing.a \
  target/x86_64-apple-ios/release/liborchardpane_pairing.a \
  -output docs/ios-client/.build/transport/iphonesimulator/liborchardpane_pairing.a

cat <<'EOF'

Built both Rust static libraries. Build the app with the pairing archive path:
  ORCHARDPANE_PAIRING_LIB=$PWD/docs/ios-client/.build/transport/iphoneos \
    xcodebuild -project docs/ios-client/OrchardMobile.xcodeproj -scheme OrchardMobile \
      -destination 'generic/platform=iOS' CODE_SIGNING_ALLOWED=NO build
EOF
