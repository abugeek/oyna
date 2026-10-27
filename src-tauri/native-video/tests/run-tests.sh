#!/bin/sh
# Build and run the non-GUI macOS native video harness (WS-07).
#
#   ./run-tests.sh            plain build
#   ./run-tests.sh address    AddressSanitizer
#   ./run-tests.sh thread     ThreadSanitizer
#   ./run-tests.sh undefined  UndefinedBehaviorSanitizer
#
# The harness includes OrchardNativeVideo.mm, so it needs the macOS SDK and the
# same frameworks the Tauri build links. It does not open a window.
set -eu

sanitizer="${1:-}"
case "$sanitizer" in
    ""|address|thread|undefined) ;;
    *)
        echo "usage: $0 [address|thread|undefined]" >&2
        exit 2
        ;;
esac

if [ -z "${DEVELOPER_DIR:-}" ] && [ -d /Applications/Xcode.app ]; then
    export DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer
fi
sdk="$(xcrun --sdk macosx --show-sdk-path)"
script_dir="$(cd "$(dirname "$0")" && pwd)"
out_dir="${TMPDIR:-/tmp}/orchard-native-video-tests"
mkdir -p "$out_dir"
binary="$out_dir/native_video_macos_test${sanitizer:+-$sanitizer}"

flags="-std=c++20 -fobjc-arc -fblocks -Wall -Wextra -Werror -g -O1 -isysroot $sdk"
if [ -n "$sanitizer" ]; then
    flags="$flags -fsanitize=$sanitizer -fno-omit-frame-pointer"
fi

# shellcheck disable=SC2086
clang++ -x objective-c++ $flags \
    "$script_dir/native_video_macos_test.mm" \
    -framework AppKit \
    -framework AVFoundation \
    -framework CoreMedia \
    -framework CoreVideo \
    -framework VideoToolbox \
    -framework QuartzCore \
    -framework Foundation \
    -lc++ \
    -o "$binary"

echo "running $binary"
if command -v gtimeout >/dev/null 2>&1; then
    gtimeout 600 "$binary"
else
    "$binary"
fi
