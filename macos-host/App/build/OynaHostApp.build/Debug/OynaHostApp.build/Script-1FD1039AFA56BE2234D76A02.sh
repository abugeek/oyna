#!/bin/sh
set -euo pipefail
# The tool target builds oyna-privileged; App/build.sh already built
# the CLI host (macos-host/build.sh). The login-window helper is the
# CLI, not the menu-bar app: only the CLI understands
# --login-window and --print-public-key.
TOOL="$BUILT_PRODUCTS_DIR/oyna-privileged"
CLI="$SRCROOT/../.build/release/oyna-host"
test -x "$TOOL"
test -x "$CLI"
mkdir -p "$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/MacOS" \
         "$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/Library/LaunchDaemons"
cp "$TOOL" "$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/MacOS/oyna-privileged"
cp "$CLI" "$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/MacOS/oyna-host"
cp "$SRCROOT/Resources/LaunchDaemons/oyna.abugeek.macos.privileged.plist" \
   "$TARGET_BUILD_DIR/$CONTENTS_FOLDER_PATH/Library/LaunchDaemons/"

