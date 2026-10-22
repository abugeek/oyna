#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

IDENTITY="${CODE_SIGN_IDENTITY:-Apple Development: abdullohabdupattaev2002@gmail.com (K678P3DVNW)}"
APP=".build/OrchardNativeClient.app"

swift build -c release
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp .build/release/OrchardNativeClient "$APP/Contents/MacOS/"
cp Info.plist "$APP/Contents/Info.plist"
codesign --force --deep --sign "$IDENTITY" "$APP"
echo "built: $(pwd)/$APP"
echo "run: open -a \"$(pwd)/$APP\" --args 192.168.1.5 5901 2560 1440 120 80000"
