#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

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

cargo build -p orchardpane-transport --release --manifest-path ../Cargo.toml
swift build -c release

BIN="$(pwd)/.build/release/orchardpane-host"
echo
echo "built: $BIN"
echo
echo "next:"
echo "  $BIN --list-displays"
echo "  $BIN --selftest --seconds 5"
echo "  $BIN --port 5901 --bitrate 20000"
