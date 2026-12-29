#!/usr/bin/env bash
# Builds the menu-bar app: the Swift host kit, then the Xcode project, then a
# stable signature (a new ad-hoc signature on every build would drop the
# Screen Recording grant, SCStreamErrorDomain -3801).
set -euo pipefail
cd "$(dirname "$0")"

# Keep native dependencies and the Xcode target on the same macOS floor.
export MACOSX_DEPLOYMENT_TARGET=13.0

# Resolve against the certificate's actual team, not Keychain order.
# An explicitly empty identity is reserved for unsigned CI/snapshot builds.
if [ -z "${OYNA_CODESIGN_IDENTITY+x}" ]; then
  OYNA_CODESIGN_IDENTITY="$(python3 ../../scripts/resolve-apple-signing.py --kind development --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}")"
elif [ -n "$OYNA_CODESIGN_IDENTITY" ]; then
  OYNA_CODESIGN_IDENTITY="$(python3 ../../scripts/resolve-apple-signing.py --kind development --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}" --identity "$OYNA_CODESIGN_IDENTITY")"
fi
export OYNA_CODESIGN_IDENTITY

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
  if [ -f "$APP/Contents/Resources/oyna-privileged" ]; then
    codesign --force --sign "$OYNA_CODESIGN_IDENTITY" \
      --identifier oyna.abugeek.macos.privileged \
      "$APP/Contents/Resources/oyna-privileged"
  fi
  codesign --force --sign "$OYNA_CODESIGN_IDENTITY" \
    --identifier oyna.abugeek.macos "$APP"
  codesign --verify --deep --strict "$APP"
fi

echo
echo "built: $APP"
echo "install: cp -R \"$APP\" /Applications/"
