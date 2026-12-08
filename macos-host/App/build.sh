#!/usr/bin/env bash
# Builds the menu-bar app: the Swift host kit, then the Xcode project, then a
# stable signature (a new ad-hoc signature on every build would drop the
# Screen Recording grant, SCStreamErrorDomain -3801).
set -euo pipefail
cd "$(dirname "$0")"

if [ -f "$HOME/.cargo/env" ]; then
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi

../build.sh

command -v xcodegen >/dev/null 2>&1 || {
  echo "xcodegen not found: brew install xcodegen" >&2
  exit 1
}

xcodegen generate --quiet

CONFIGURATION="${CONFIGURATION:-Release}"
DERIVED="$(pwd)/.build"
xcodebuild \
  -project OynaHostApp.xcodeproj \
  -scheme OynaHostApp \
  -configuration "$CONFIGURATION" \
  -derivedDataPath "$DERIVED" \
  CODE_SIGNING_ALLOWED=NO \
  build

APP="$DERIVED/Build/Products/$CONFIGURATION/Oyna.app"
if [ ! -d "$APP" ]; then
  echo "expected app at $APP" >&2
  exit 1
fi

if [ -z "${OYNA_CODESIGN_IDENTITY+x}" ] && command -v security >/dev/null 2>&1; then
  OYNA_CODESIGN_IDENTITY="$(security find-identity -v -p codesigning 2>/dev/null \
    | sed -n 's/^[[:space:]]*[0-9][0-9]*)[[:space:]]*\([0-9A-F]\{40\}\)[[:space:]]*"Apple Development:.*$/\1/p' \
    | head -n 1 || true)"
fi

if [ -n "${OYNA_CODESIGN_IDENTITY:-}" ]; then
  # Nested code is signed first with its own identifier, then the app signs
  # over it (no --deep: --deep would give the daemon the app's identifier,
  # which blurs "who called the daemon" in its own logs and in Login Items).
  codesign --force --sign "$OYNA_CODESIGN_IDENTITY" \
    --identifier oyna.abugeek.macos.privileged \
    "$APP/Contents/MacOS/oyna-privileged"
  codesign --force --sign "$OYNA_CODESIGN_IDENTITY" \
    --identifier oyna.abugeek.macos.loginwindow-helper \
    "$APP/Contents/MacOS/oyna-host"
  codesign --force --sign "$OYNA_CODESIGN_IDENTITY" \
    --identifier oyna.abugeek.macos "$APP"
  codesign --verify --deep --strict "$APP"
fi

echo
echo "built: $APP"
echo "install: cp -R \"$APP\" /Applications/"
