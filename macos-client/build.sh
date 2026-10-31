#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

IDENTITY="${CODE_SIGN_IDENTITY:-Apple Development: abdullohabdupattaev2002@gmail.com (K678P3DVNW)}"
APP=".build/OrchardNativeClient.app"

swift build -c release
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp .build/release/OrchardNativeClient "$APP/Contents/MacOS/"
cp Info.plist "$APP/Contents/Info.plist"

# App icon: actool compiles the Icon Composer file into Assets.car (Liquid Glass,
# macOS 26+) and AppIcon.icns (macOS 13-15), and reports the Info.plist keys.
ICON_PLIST="$(mktemp)"
xcrun actool ../assets/brand/oyna/platforms/apple/AppIcon.icon \
  --compile "$APP/Contents/Resources" --platform macosx \
  --minimum-deployment-target 13.0 --app-icon AppIcon \
  --output-partial-info-plist "$ICON_PLIST" >/dev/null
/usr/libexec/PlistBuddy -c "Merge $ICON_PLIST" "$APP/Contents/Info.plist"
rm -f "$ICON_PLIST"
codesign --force --deep --sign "$IDENTITY" "$APP"
echo "built: $(pwd)/$APP"
echo "run: open -a \"$(pwd)/$APP\" --args 192.168.1.5 5901 2560 1440 120 80000"
