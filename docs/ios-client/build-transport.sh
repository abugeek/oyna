#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
rustup target add aarch64-apple-ios aarch64-apple-ios-sim x86_64-apple-ios
cargo build -p orchardpane-transport --release --target aarch64-apple-ios
cargo build -p orchardpane-transport --release --target aarch64-apple-ios-sim
cargo build -p orchardpane-transport --release --target x86_64-apple-ios
mkdir -p docs/ios-client/.build/transport/iphoneos docs/ios-client/.build/transport/iphonesimulator
cp target/aarch64-apple-ios/release/liborchardpane_transport.a docs/ios-client/.build/transport/iphoneos/
lipo -create target/aarch64-apple-ios-sim/release/liborchardpane_transport.a \
  target/x86_64-apple-ios/release/liborchardpane_transport.a \
  -output docs/ios-client/.build/transport/iphonesimulator/liborchardpane_transport.a
