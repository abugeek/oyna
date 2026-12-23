#!/usr/bin/env bash
# ./run.sh mac | android | iphone DEVICE_ID | logs [DEVICE_ID]
set -euo pipefail
cd "$(dirname "$0")"
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ADB="$ANDROID_HOME/platform-tools/adb"
APP=oyna.abugeek.touchspike

xcode() { # scheme destination
  (cd apple && xcodegen generate --quiet && xcodebuild -quiet -project TouchSpike.xcodeproj \
    -scheme "$1" -destination "$2" -derivedDataPath "../.build/$1" -allowProvisioningUpdates build)
}

case "${1:-}" in
  mac)
    xcode TouchMac platform=macOS
    open .build/TouchMac/Build/Products/Debug/TouchMac.app ;;
  android)
    ../../android-client/gradlew -q -p android assembleDebug
    "$ADB" install -r android/build/outputs/apk/debug/TouchSpike-debug.apk
    "$ADB" shell am start -n "$APP/.MainActivity" ;;
  iphone)
    ID="${2:?Usage: run.sh iphone DEVICE_ID (see: xcrun devicectl list devices)}"
    xcode TouchPhone "id=$ID"
    xcrun devicectl device install app --device "$ID" .build/TouchPhone/Build/Products/Debug-iphoneos/TouchPhone.app
    xcrun devicectl device process launch --device "$ID" --terminate-existing "$APP" ;;
  logs)
    mkdir -p logs
    "$ADB" exec-out run-as "$APP" cat files/touch.csv > logs/android.csv || rm -f logs/android.csv
    cp "$HOME/Library/Application Support/TouchSpike/touch.csv" logs/mac.csv 2>/dev/null || true
    [[ -z "${2:-}" ]] || xcrun devicectl device copy from --device "$2" --domain-type appDataContainer \
      --domain-identifier "$APP" --source "Library/Application Support/TouchSpike/touch.csv" \
      --destination logs/iphone.csv
    python3 analyze.py logs/*.csv ;;
  *) sed -n 2p "$0"; exit 1 ;;
esac
