#!/usr/bin/env bash
# Installs the login-window helper (plan 02, spike S2 step 1).
#
# Runs as root. The helper is the same Oyna Host binary in `--login-window`
# mode: it keeps its own identity under /Library/Application Support/Oyna and
# serves on port 5902 while nobody is signed in.
#
# After this, sign out (or restart) to test. Undo with
# scripts/uninstall-login-window-agent.sh.
set -euo pipefail

APP="${OYNA_APP:-/Applications/Oyna Host.app}"
# The login-window helper is the CLI, not the SwiftUI app: only the CLI
# understands --login-window and --print-public-key (plan 02 M2).
BINARY="$APP/Contents/MacOS/oyna-host"
LABEL="dev.oyna.hostapp.loginwindow"
PLIST="/Library/LaunchAgents/$LABEL.plist"
IDENTITY_DIR="/Library/Application Support/Oyna/loginwindow"

if [ "$(id -u)" -ne 0 ]; then
  echo "run this with sudo: sudo $0" >&2
  exit 1
fi
if [ ! -x "$BINARY" ]; then
  echo "no Oyna Host binary at $BINARY (set OYNA_APP)" >&2
  exit 1
fi

# Root-owned and unreadable to the user session: the helper's key is not the
# person's key, and a signed-in user must not be able to replace it.
install -d -m 0700 -o root -g wheel "$IDENTITY_DIR"

cat > "$PLIST" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$BINARY</string>
    <string>--login-window</string>
    <string>--log-input</string>
    <string>--device-dir</string>
    <string>$IDENTITY_DIR</string>
  </array>
  <key>LimitLoadToSessionType</key>
  <string>LoginWindow</string>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>/Library/Logs/Oyna/loginwindow.log</string>
  <key>StandardErrorPath</key>
  <string>/Library/Logs/Oyna/loginwindow.log</string>
</dict>
</plist>
PLIST
chmod 0644 "$PLIST"
chown root:wheel "$PLIST"
install -d -m 0755 -o root -g wheel /Library/Logs/Oyna

echo "installed $PLIST"
echo "identity directory: $IDENTITY_DIR"

# Create the helper identity now, as root, so the installer can print the key
# and the user-session app can pair it as a sibling before anyone signs out.
KEY="$("$BINARY" --print-public-key --device-dir "$IDENTITY_DIR" --file-keystore 2>/dev/null | tail -1)"
if [ -n "$KEY" ]; then
  echo "helper public key: $KEY"
  echo "record it: the app adds this key as a paired sibling (plan 02 trust bootstrap)."
else
  echo "warning: could not read the helper public key; run --print-public-key by hand" >&2
fi

echo
echo "next: sign out (Apple menu > Log Out) and check from the other device."
echo "the helper does not start in the current session by design."
