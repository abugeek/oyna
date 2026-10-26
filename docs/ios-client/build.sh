#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
bash build-transport.sh
xcodegen generate
xcodebuild -project OrchardMobile.xcodeproj -scheme OrchardMobile \
  -destination 'generic/platform=iOS Simulator' -derivedDataPath .build \
  build
