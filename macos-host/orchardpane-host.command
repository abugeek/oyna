#!/bin/sh
# Sample OrchardPane host launcher.
#
# macOS attributes Screen Recording and Accessibility permissions to the app
# that starts the host, so launch this from Terminal:
#
#   chmod +x macos-host/orchardpane-host.command
#   open -a Terminal macos-host/orchardpane-host.command
#
# caffeinate keeps the display awake while streaming. ScreenCaptureKit reports
# no displays on a sleeping panel, and waking it can reset a custom display
# mode (for example a headless 1440p configuration).
cd "$(dirname "$0")" || exit 1

# Defaults: native display size, 60 fps, constant quality 0.72, 40 Mbps hard
# ceiling. The Windows viewer's selected ceiling (20 Mbps by default) wins when
# it is lower; the quality selector overrides --quality per session.
caffeinate -d -i -m ./.build/release/orchardpane-host \
  --port 5901 --bitrate 40000 2>&1 | tee -a /tmp/orchardpane-host.log
