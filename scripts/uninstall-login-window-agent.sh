#!/usr/bin/env bash
# Removes the login-window helper (plan 02). Runs as root.
#
# The helper identity is kept by default, so reinstalling keeps the same key and
# paired devices do not have to pair again. Pass --forget-identity to delete it.
set -euo pipefail

LABEL="dev.oyna.hostapp.loginwindow"
PLIST="/Library/LaunchAgents/$LABEL.plist"
IDENTITY_DIR="/Library/Application Support/Oyna/loginwindow"

if [ "$(id -u)" -ne 0 ]; then
  echo "run this with sudo: sudo $0" >&2
  exit 1
fi

if [ -f "$PLIST" ]; then
  rm -f "$PLIST"
  echo "removed $PLIST"
else
  echo "no plist at $PLIST"
fi

# Best effort: if this ever runs inside a loginwindow session, stop it now.
launchctl bootout "loginwindow/$LABEL" 2>/dev/null || true

if [ "${1:-}" = "--forget-identity" ]; then
  rm -rf "$IDENTITY_DIR"
  echo "deleted $IDENTITY_DIR (the helper will need a new pairing)"
else
  echo "kept $IDENTITY_DIR (pass --forget-identity to delete it)"
fi
