#!/bin/sh
# Sample Oyna host launcher.
#
# macOS attributes Screen Recording and Accessibility permissions to the app
# that starts the host, so launch this from Terminal:
#
#   chmod +x macos-host/oyna-host.command
#   open -a Terminal macos-host/oyna-host.command
#
# caffeinate keeps the display awake while streaming. ScreenCaptureKit reports
# no displays on a sleeping panel, and waking it can reset a custom display
# mode (for example a headless 1440p configuration). -d prevents future sleep;
# -u -t 2 wakes a panel that was already asleep before the host starts.
cd "$(dirname "$0")" || exit 1

caffeinate -u -t 2

# Defaults: native display size, high-refresh ceiling (144 fps), constant
# quality 0.72, 80 Mbps hard ceiling. The Windows viewer's selected fps and
# ceiling win when they are lower; the quality selector overrides --quality per
# session. "Match Mac refresh" in the viewer switches the panel to the selected
# rate (90/120/144) before capture starts.
#
# No identity flag: the host uses the menu-bar app's device identity
# (~/Library/Application Support/dev.oyna.hostapp/device) and serves TLS only.
# A plaintext listener was removed (plan 13 SEC2); pass --device-dir to use a
# different store, or --pairing-key-file for the legacy long-code path.
caffeinate -d -i -m ./.build/release/oyna-host \
  --port 5901 --fps 144 --bitrate 80000 2>&1 | tee -a /tmp/oyna-host.log
