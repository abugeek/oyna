#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

if ! command -v swift >/dev/null 2>&1; then
  echo "swift not found. Install Xcode Command Line Tools: xcode-select --install" >&2
  exit 1
fi

swift build -c release

BIN="$(pwd)/.build/release/orchardpane-host"
echo
echo "built: $BIN"
echo
echo "next:"
echo "  $BIN --list-displays"
echo "  $BIN --selftest --seconds 5"
echo "  $BIN --port 5901 --bitrate 20000"
