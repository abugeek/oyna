#!/usr/bin/env python3
"""Writes Android vector drawables from Material Symbols (Rounded, weight 400).

Usage: python3 tools/design/gen_android_symbols.py <material-symbols-svg-400 package dir> android-client/app/src/main/res
The package is @material-symbols/svg-400 (Apache-2.0). Add a name to SYMBOLS and run again.
"""
import re
import sys

SYMBOLS = [
    "keyboard", "mouse", "touch_app", "desktop_windows", "stadia_controller",
    "mouse_lock", "mouse_lock_off", "edit", "check", "restart_alt",
    "left_panel_close", "left_panel_open", "more_horiz", "keyboard_arrow_up", "close",
]

src, res = sys.argv[1], sys.argv[2]
for name in SYMBOLS:
    svg = open(f"{src}/rounded/{name}.svg", encoding="utf-8").read()
    paths = re.findall(r'<path d="([^"]+)"', svg)
    body = "\n".join(f'        <path android:fillColor="@android:color/white" android:pathData="{d}" />' for d in paths)
    xml = f'''<?xml version="1.0" encoding="utf-8"?>
<!-- Material Symbols Rounded "{name}" (Apache-2.0), tools/design/gen_android_symbols.py. -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="24dp"
    android:height="24dp"
    android:viewportWidth="960"
    android:viewportHeight="960"
    android:autoMirrored="false">
    <group android:translateY="960">
{body}
    </group>
</vector>
'''
    open(f"{res}/drawable/ic_sym_{name}.xml", "w", encoding="utf-8").write(xml)
print(f"wrote {len(SYMBOLS)} symbols")
