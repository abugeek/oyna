#!/usr/bin/env bash
# Packages a built "Oyna.app" into a versioned, drag-to-Applications .dmg
# and writes dist/SHA256SUMS next to it.
#
#   bash scripts/make-macos-installer.sh                 # local, ad-hoc signed
#   OYNA_CODESIGN_IDENTITY="Developer ID Application: … (TEAMID)" \
#   OYNA_NOTARY_PROFILE=oyna-notary \
#     bash scripts/make-macos-installer.sh               # release, signed + notarized
#
# The version comes from the repository-root VERSION file (one place, see
# docs/packaging.md). The script reports drift against `hostVersion` in
# macos-host/Sources/OynaHostKit/Log.swift and MARKETING_VERSION in
# macos-host/App/project.yml, and stamps the built app's Info.plist when that
# disagrees, so the shipped bundle always carries the VERSION file's number.
#
# Signing: resolve the correct Developer ID Application for notarization;
# without a release identity/profile the output is ad-hoc, for local use only.
# Notarization: only when OYNA_NOTARY_PROFILE is set (a `notarytool
# store-credentials` profile); without it the step is skipped with a message.
#
# The app is copied to a staging directory before stamping and signing, so the
# build product is never modified.
#
# Options:
#   -o, --output DIR        where the .dmg and SHA256SUMS go (default: dist/)
#       --identity NAME     codesign identity (default: $OYNA_CODESIGN_IDENTITY)
#       --notary-profile P  notarytool keychain profile (default: $OYNA_NOTARY_PROFILE)
#       --check             only report versions and drift, build nothing
#       --strict            exit 1 when VERSION, hostVersion and project.yml disagree
#       --check-signing     validate the app bundle and release identity; do not sign/upload
#       --keep-staging      keep the staging directory for inspection
#   -h, --help              this text
#
# Positional argument: the app to package (default: the Release build from
# macos-host/App/build.sh).
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VERSION_FILE="$ROOT/VERSION"
APP="$ROOT/macos-host/App/.build/Build/Products/Release/Oyna.app"
OUTPUT="$ROOT/dist"
IDENTITY="${OYNA_CODESIGN_IDENTITY:-}"
NOTARY_PROFILE="${OYNA_NOTARY_PROFILE:-}"
CHECK_ONLY=0
CHECK_SIGNING=0
STRICT=0
KEEP_STAGING=0

say() { printf '%s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
  awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
  exit 0
}

while [ $# -gt 0 ]; do
  case "$1" in
    -o|--output) OUTPUT="${2:?--output needs a directory}"; shift 2 ;;
    --identity) IDENTITY="${2:?--identity needs a value}"; shift 2 ;;
    --notary-profile) NOTARY_PROFILE="${2:?--notary-profile needs a value}"; shift 2 ;;
    --check) CHECK_ONLY=1; shift ;;
    --check-signing) CHECK_SIGNING=1; shift ;;
    --strict) STRICT=1; shift ;;
    --keep-staging) KEEP_STAGING=1; shift ;;
    -h|--help) usage ;;
    --*) die "unknown option: $1" ;;
    *) APP="$1"; shift ;;
  esac
done

[ -f "$VERSION_FILE" ] || die "missing $VERSION_FILE (the single source of the app version)"
VERSION="$(tr -d '[:space:]' < "$VERSION_FILE")"
case "$VERSION" in
  ''|*[!0-9A-Za-z.+-]*) die "VERSION holds an unusable version: '$VERSION'" ;;
esac
case "$VERSION" in
  [0-9]*.[0-9]*.[0-9]*) ;;
  *) die "VERSION must be major.minor.patch, got '$VERSION'" ;;
esac

# --- version single source: report every place that duplicates it ------------
SWIFT_VERSION="$(sed -n 's/^public let hostVersion = "\(.*\)"$/\1/p' \
  "$ROOT/macos-host/Sources/OynaHostKit/Log.swift" | head -1)"
PROJECT_VERSION="$(sed -n 's/^[[:space:]]*MARKETING_VERSION:[[:space:]]*"\(.*\)"[[:space:]]*$/\1/p' \
  "$ROOT/macos-host/App/project.yml" | head -1)"
APP_PLIST_VERSION=""
if [ -f "$APP/Contents/Info.plist" ]; then
  APP_PLIST_VERSION="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' \
    "$APP/Contents/Info.plist" 2>/dev/null || true)"
fi

DRIFT=0
[ -n "$SWIFT_VERSION" ] && [ "$SWIFT_VERSION" != "$VERSION" ] && DRIFT=1
[ -n "$PROJECT_VERSION" ] && [ "$PROJECT_VERSION" != "$VERSION" ] && DRIFT=1
[ -n "$APP_PLIST_VERSION" ] && [ "$APP_PLIST_VERSION" != "$VERSION" ] && DRIFT=1

say "Oyna installer"
say "  VERSION file      $VERSION"
say "  hostVersion       ${SWIFT_VERSION:-<not found>}   (macos-host/Sources/OynaHostKit/Log.swift)"
say "  MARKETING_VERSION ${PROJECT_VERSION:-<not found>}   (macos-host/App/project.yml)"
say "  app Info.plist    ${APP_PLIST_VERSION:-<app not built>}   ($APP)"
if [ "$DRIFT" -eq 1 ]; then
  say ""
  say "warning: the app version is not the same everywhere; VERSION wins."
  if [ "$CHECK_ONLY" -eq 0 ]; then
    say "         the packaged app's Info.plist will be stamped to $VERSION."
  fi
  say "         update hostVersion and MARKETING_VERSION in the same commit as VERSION"
  say "         (docs/packaging.md, 'Bumping the version')."
fi

if [ "$CHECK_ONLY" -eq 1 ]; then
  if [ "$DRIFT" -eq 1 ] && [ "$STRICT" -eq 1 ]; then
    die "version drift (--strict)"
  fi
  exit 0
fi
if [ "$DRIFT" -eq 1 ] && [ "$STRICT" -eq 1 ]; then
  die "version drift (--strict): fix hostVersion/MARKETING_VERSION before packaging"
fi

[ -d "$APP" ] || die "no app at $APP — run macos-host/App/build.sh first, or pass the app path"
[ -x "$APP/Contents/MacOS/Oyna" ] || die "$APP has no Contents/MacOS/Oyna"
BUNDLE_ID="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")"
[ "$BUNDLE_ID" = "oyna.abugeek.macos" ] || die "unexpected bundle id '$BUNDLE_ID'; expected the direct host, not the Store edition"

# Release signing is never inferred from Keychain order or accepted from the
# wrong team. Resolve the already-installed certificate before changing files.
if [ -z "$IDENTITY" ] && [ -n "$NOTARY_PROFILE" ]; then
  IDENTITY="$(python3 "$ROOT/scripts/resolve-apple-signing.py" --kind developer-id --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}")"
elif [ -n "$IDENTITY" ] && [ "$IDENTITY" != "-" ]; then
  IDENTITY="$(python3 "$ROOT/scripts/resolve-apple-signing.py" --kind developer-id --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}" --identity "$IDENTITY")"
fi
if [ -z "$IDENTITY" ]; then IDENTITY="-"; fi
if [ -n "$NOTARY_PROFILE" ] && [ "$IDENTITY" = "-" ]; then
  die "notarization requires a matching Developer ID Application identity"
fi
if [ "$IDENTITY" = "-" ]; then
  say "signing: ad-hoc (local testing only)"
else
  say "signing: verified Developer ID Application for intended team"
fi
if [ "$CHECK_SIGNING" -eq 1 ]; then
  [ "$IDENTITY" != "-" ] || die "no Developer ID release identity selected; set OYNA_NOTARY_PROFILE or --identity"
  say "Release signing selection passed; nothing signed or uploaded."
  exit 0
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/oyna-dmg.XXXXXX")"
cleanup() {
  if [ "$KEEP_STAGING" -eq 1 ]; then
    say "staging kept at $WORK"
  else
    rm -rf "$WORK"
  fi
}
trap cleanup EXIT

STAGE="$WORK/root"
mkdir -p "$STAGE"
ditto "$APP" "$STAGE/Oyna.app"
# The one UI element that makes the image drag-to-Applications.
ln -s /Applications "$STAGE/Applications"

STAGED="$STAGE/Oyna.app"
PLIST="$STAGED/Contents/Info.plist"
STAMPED=""
if [ "$APP_PLIST_VERSION" != "$VERSION" ]; then
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$PLIST" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleShortVersionString string $VERSION" "$PLIST"
  case "$VERSION" in
    *[!0-9.]*) ;;  # prerelease tags are not valid CFBundleVersion numbers
    *) /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $VERSION" "$PLIST" 2>/dev/null \
         || /usr/libexec/PlistBuddy -c "Add :CFBundleVersion string $VERSION" "$PLIST" ;;
  esac
  STAMPED="yes"
  say "stamped Info.plist: $APP_PLIST_VERSION -> $VERSION"
fi

# Sign from inside out. Preserve each existing component's identifier; do
# not use --deep for signing. --deep is only appropriate for verification.
SIGN_ARGS=(--force --sign "$IDENTITY")
if [ "$IDENTITY" != "-" ]; then
  SIGN_ARGS+=(--options runtime)
  if [ -n "$NOTARY_PROFILE" ]; then SIGN_ARGS+=(--timestamp); fi
fi
codesign "${SIGN_ARGS[@]}" --identifier oyna.abugeek.macos.privileged "$STAGED/Contents/MacOS/oyna-privileged"
codesign "${SIGN_ARGS[@]}" --identifier oyna.abugeek.macos.loginwindow-helper "$STAGED/Contents/MacOS/oyna-host"
if [ -f "$STAGED/Contents/Resources/oyna-privileged" ]; then
  codesign "${SIGN_ARGS[@]}" --identifier oyna.abugeek.macos.privileged "$STAGED/Contents/Resources/oyna-privileged"
fi
codesign "${SIGN_ARGS[@]}" --identifier oyna.abugeek.macos "$STAGED"
codesign --verify --deep --strict "$STAGED"

if [ -n "$NOTARY_PROFILE" ]; then
  say ""
  say "notarizing the app (profile: $NOTARY_PROFILE)"
  APP_ZIP="$WORK/Oyna-$VERSION.zip"
  ditto -c -k --keepParent "$STAGED" "$APP_ZIP"
  xcrun notarytool submit "$APP_ZIP" --keychain-profile "$NOTARY_PROFILE" --wait \
    || die "notarytool rejected the app; see: xcrun notarytool log <id> --keychain-profile $NOTARY_PROFILE"
  xcrun stapler staple "$STAGED"
  xcrun stapler validate "$STAGED"
else
  say ""
  say "notarization: skipped (OYNA_NOTARY_PROFILE is not set)"
fi

mkdir -p "$OUTPUT"
DMG="$OUTPUT/Oyna-$VERSION.dmg"
VOLNAME="Oyna $VERSION"
say ""
say "creating $DMG"
hdiutil create \
  -volname "$VOLNAME" \
  -srcfolder "$STAGE" \
  -fs HFS+ \
  -format UDZO \
  -ov \
  "$DMG"
say ""
hdiutil verify "$DMG"

if [ -n "$NOTARY_PROFILE" ]; then
  say ""
  say "notarizing the disk image"
  xcrun notarytool submit "$DMG" --keychain-profile "$NOTARY_PROFILE" --wait \
    || die "notarytool rejected the disk image; see: xcrun notarytool log <id> --keychain-profile $NOTARY_PROFILE"
  xcrun stapler staple "$DMG"
  xcrun stapler validate "$DMG"
  spctl --assess --type open --context context:primary-signature -vv "$DMG" || \
    die "Gatekeeper rejects the notarized disk image"
  spctl --assess --type execute -vv "$STAGED" || \
    die "Gatekeeper rejects the notarized app"
fi

# SHA256SUMS is written in the dist directory so the file names in it are the
# bare download names, the same shape `shasum -a 256 -c` expects.
(
  cd "$OUTPUT"
  shasum -a 256 "$(basename "$DMG")" > SHA256SUMS
) || die "could not write $OUTPUT/SHA256SUMS"

SUM="$(awk '{print $1}' "$OUTPUT/SHA256SUMS")"
SIZE="$(du -h "$DMG" | awk '{print $1}')"
say ""
say "dmg      $DMG ($SIZE)"
say "sha256   $SUM"
say "sums     $OUTPUT/SHA256SUMS"
say ""
say "check:   (cd \"$OUTPUT\" && shasum -a 256 -c SHA256SUMS)"
say "mount:   hdiutil attach \"$DMG\""
say "install: drag 'Oyna' onto the Applications link"
