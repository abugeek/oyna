#!/usr/bin/env bash
# Builds the app for the simulator: Rust slices first, then the generated
# Xcode project, then xcodebuild. The objective is `xcodebuild -sdk
# iphonesimulator` green, so this stays one command.
set -euo pipefail
cd "$(dirname "$0")"
bash build-transport.sh
xcodegen generate
xcodebuild -project Oyna.xcodeproj -scheme Oyna \
  -sdk iphonesimulator -configuration Debug \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath .build \
  build
