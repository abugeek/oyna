#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

# Match the declared Xcode and SwiftPM macOS deployment floor. The native
# dependency compiler must not silently use the installed SDK version.
export MACOSX_DEPLOYMENT_TARGET=13.0

# Resolve against the certificate's actual team, not Keychain order.
# An explicitly empty identity is reserved for unsigned CI/snapshot builds.
if [ -z "${OYNA_CODESIGN_IDENTITY+x}" ]; then
  OYNA_CODESIGN_IDENTITY="$(python3 ../scripts/resolve-apple-signing.py --kind development --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}")"
elif [ -n "$OYNA_CODESIGN_IDENTITY" ]; then
  OYNA_CODESIGN_IDENTITY="$(python3 ../scripts/resolve-apple-signing.py --kind development --team "${OYNA_APPLE_TEAM_ID:-JVSN9NMGVQ}" --identity "$OYNA_CODESIGN_IDENTITY")"
fi
export OYNA_CODESIGN_IDENTITY

if ! command -v swift >/dev/null 2>&1; then
  echo "swift not found. Install Xcode Command Line Tools: xcode-select --install" >&2
  exit 1
fi

if [ -f "$HOME/.cargo/env" ]; then
  # rustup installs Cargo outside the non-interactive SSH PATH.
  # shellcheck disable=SC1091
  . "$HOME/.cargo/env"
fi
if ! command -v cargo >/dev/null 2>&1; then
  echo "cargo not found. Install Rust: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y" >&2
  exit 1
fi

# One cargo call for every Rust library the app links. Separate `-p` calls
# resolve features per package, so each FFI staticlib would embed its own,
# differently-hashed copy of `oyna-transport` and the merge below could not
# collapse them (38 duplicate symbols, or unresolved mangled names when one
# copy is dropped). One call unifies the features: the copies are identical.
cargo build -p oyna-transport -p oyna-core-ffi -p oyna-viewer-ffi -p oyna-host-ffi \
  --release --manifest-path ../Cargo.toml

# Reject stale cached objects that would make the advertised floor untrue.
python3 ../scripts/check-macos-archive-floor.py --floor "$MACOSX_DEPLOYMENT_TARGET" \
  ../target/release/liboyna_core_ffi.a \
  ../target/release/liboyna_viewer_ffi.a \
  ../target/release/liboyna_host_ffi.a

# Generated UniFFI sources are not committed. Put them where Package.swift
# expects them before SwiftPM loads the package.
GEN=../target/uniffi-swift
rm -rf "$GEN"
mkdir -p "$GEN" \
  ../apple-client-core/Sources/OynaStreamCore/Generated \
  ../apple-client-core/Sources/CCoreFfi/include
cargo run -q --manifest-path ../Cargo.toml -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library ../target/release/liboyna_core_ffi.dylib \
  --language swift --out-dir "$GEN" --no-format
cp "$GEN/oyna_core_ffi.swift" ../apple-client-core/Sources/OynaStreamCore/Generated/
cp "$GEN/oyna_core_ffiFFI.h" ../apple-client-core/Sources/CCoreFfi/include/
cp "$GEN/oyna_core_ffiFFI.modulemap" ../apple-client-core/Sources/CCoreFfi/include/module.modulemap

# Phase 3 plans 02, 05 and 06: the shared viewer logic — the controller
# mapping, the on-screen gamepad layout and the Desk/Game rule table. A second
# static library beside the core's, because the viewer needs it and the
# identity/pairing core does not.
VIEWERFFI=../target/uniffi-swift/viewer-ffi
rm -rf "$VIEWERFFI"
mkdir -p "$VIEWERFFI" ../apple-client-core/Sources/CViewerFfi/include
cargo run -q --manifest-path ../Cargo.toml -p oyna-viewer-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library ../target/release/liboyna_viewer_ffi.dylib \
  --language swift --out-dir "$VIEWERFFI" --no-format
cp "$VIEWERFFI/oyna_viewer_ffi.swift" ../apple-client-core/Sources/OynaStreamCore/Generated/
cp "$VIEWERFFI/oyna_viewer_ffiFFI.h" ../apple-client-core/Sources/CViewerFfi/include/
cp "$VIEWERFFI/oyna_viewer_ffiFFI.modulemap" ../apple-client-core/Sources/CViewerFfi/include/module.modulemap

# Plan 09-M6: the menu-bar app's Rust-engine control surface. Generated (not
# committed) like the core bindings; Package.swift expects these paths.
HOSTFFI=../target/uniffi-swift/host-ffi
rm -rf "$HOSTFFI"
mkdir -p "$HOSTFFI" Sources/OynaHostFfi Sources/CHostFfi/include
cargo run -q --manifest-path ../Cargo.toml -p oyna-host-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library ../target/release/liboyna_host_ffi.dylib \
  --language swift --out-dir "$HOSTFFI" --no-format
cp "$HOSTFFI/oyna_host_ffi.swift" Sources/OynaHostFfi/
cp "$HOSTFFI/oyna_host_ffiFFI.h" Sources/CHostFfi/include/
cp "$HOSTFFI/oyna_host_ffiFFI.modulemap" Sources/CHostFfi/include/module.modulemap

# One archive, not three. Every FFI staticlib embeds its own copy of
# `oyna-transport` and `oyna-protocol`, so linking more than one of them is a
# duplicate-symbol error the moment a third joins — which is exactly what the
# menu-bar app does (core and viewer through `OynaStreamCore`, host through
# `OynaHostFfi`).
#
# `libtool -static` alone is not enough: it concatenates the members, so the
# linker still pulls two copies of the same object. Extracting each archive and
# copying the objects into one directory with `cp -n` collapses the duplicates
# by name — they are byte-identical, only the archive index differs — and
# `libtool` then builds one archive from the unique set.
TARGET="$(cd ../target/release && pwd)"
APPLELIB="$TARGET/liboyna_apple.a"
MERGEDIR="$GEN/merged"
EXTRACT="$GEN/extract"
rm -rf "$MERGEDIR" "$EXTRACT" "$APPLELIB"
mkdir -p "$MERGEDIR"
for archive in core_ffi viewer_ffi host_ffi; do
  rm -rf "$EXTRACT"
  mkdir -p "$EXTRACT"
  # `__.SYMDEF` is the archive index and is not an object; skip it.
  (cd "$EXTRACT" && ar x "$TARGET/liboyna_$archive.a" 2>/dev/null || true)
  cp -n "$EXTRACT"/*.o "$MERGEDIR"/ 2>/dev/null || true
done
libtool -static -o "$APPLELIB" "$MERGEDIR"/*.o 2>/dev/null
python3 ../scripts/check-macos-archive-floor.py --floor "$MACOSX_DEPLOYMENT_TARGET" "$APPLELIB"
rm -rf "$MERGEDIR" "$EXTRACT"

swift build -c release

BIN="$(pwd)/.build/release/oyna-host"

# macOS keys Screen Recording permission to the binary's code signature. An
# ad-hoc signature changes on every build, so each rebuild silently loses the
# grant (SCStreamErrorDomain -3801). Signing with a stable identity, e.g.
#   OYNA_CODESIGN_IDENTITY="Apple Development: you@example.com (TEAMID)"
# keeps one grant valid across rebuilds.


if [ -n "${OYNA_CODESIGN_IDENTITY:-}" ]; then
  codesign --force --sign "$OYNA_CODESIGN_IDENTITY" --identifier dev.oyna.host "$BIN"
fi
echo
echo "built: $BIN"
echo
echo "next:"
echo "  $BIN --list-displays"
echo "  $BIN --selftest --seconds 5"
echo "  $BIN --port 5901 --bitrate 20000"
