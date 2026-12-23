#!/usr/bin/env bash
# ./run.sh android | iphone DEVICE_ID | send ARGS... | log android | log iphone DEVICE_ID
set -euo pipefail
cd "$(dirname "$0")"
root=$PWD
export ANDROID_HOME="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
ADB="$ANDROID_HOME/platform-tools/adb"
APP=oyna.abugeek.dropspike
send() { (cd rust && cargo run -q --release --bin send -- "$@" 2>&1 | grep -v '^warning' ); }
key() { DROP_SPIKE_SENDER=$(cd rust && ./target/release/send key); export DROP_SPIKE_SENDER; }

case "${1:-}" in
  android)
    key
    (cd rust && CARGO_TARGET_DIR="$root/.build/rust-android" cargo ndk -t arm64-v8a \
      -o "$root/android/src/main/jniLibs" build --release --lib)
    ../../android-client/gradlew -q -p android assembleDebug
    for idea in low normal wake exempt manual; do
      "$ADB" install -r "android/build/outputs/apk/$idea/debug/DropSpike-$idea-debug.apk"
      id=$APP; [[ $idea == low ]] || id=$APP.$idea
      "$ADB" shell am start -n "$id/$APP.MainActivity"
      # One question at a time: wait for the person before opening the next app.
      until "$ADB" shell dumpsys package "$id" | grep -q "POST_NOTIFICATIONS: granted=true"; do sleep 1; done
      [[ $idea != exempt ]] || until "$ADB" shell dumpsys deviceidle whitelist | grep -q "$id,"; do sleep 1; done
      sleep 5 # opening the next app too soon stops this one before its service starts
      echo "READY $idea"
    done
    # Honor only: turn off automatic management for "Drop manual" here.
    "$ADB" shell am start -n com.hihonor.systemmanager/.startupmgr.ui.StartupNormalAppListActivity || true ;;
  iphone)
    ID="${2:?needs DEVICE_ID}"
    key
    (cd rust && CARGO_TARGET_DIR="$root/.build/rust-ios" IPHONEOS_DEPLOYMENT_TARGET=26.0 \
      cargo build --release --lib --target aarch64-apple-ios)
    (cd apple && xcodegen generate --quiet && xcodebuild -quiet -project DropSpike.xcodeproj -scheme DropPhone \
      -destination "id=$ID" -derivedDataPath ../.build/ios -allowProvisioningUpdates build)
    xcrun devicectl device install app --device "$ID" .build/ios/Build/Products/Debug-iphoneos/DropPhone.app
    xcrun devicectl device process launch --device "$ID" --terminate-existing "$APP" ;;
  send) shift; send "$@" ;;
  log)
    if [[ "${2:-}" == android ]]; then "$ADB" exec-out run-as "$APP" cat files/results.txt
    else
      xcrun devicectl device copy from --device "${3:?needs DEVICE_ID}" --domain-type appDataContainer \
        --domain-identifier "$APP" --source Documents/results.txt --destination .build/iphone.txt >/dev/null
      cat .build/iphone.txt
    fi ;;
  *) sed -n 2p "$0"; exit 1 ;;
esac
