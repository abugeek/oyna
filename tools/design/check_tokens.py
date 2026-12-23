#!/usr/bin/env python3
"""Checks that each Oyna app uses the shared interface tokens.

Usage: python3 tools/design/check_tokens.py [repo root]
Reads assets/brand/oyna/tokens/oyna-ui.tokens.json and looks for each value
where the apps define it. Exits 1 and names the file when one has drifted.
"""
import json
import re
import sys
from pathlib import Path

root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parents[2])
tokens = json.loads((root / "assets/brand/oyna/tokens/oyna-ui.tokens.json").read_text(encoding="utf-8"))["oyna"]


def value(path: str) -> str:
    node = tokens
    for part in path.split("."):
        node = node[part]
    return node["$value"]


def hex_parts(color: str) -> tuple[str, str, str]:
    c = color.lstrip("#").upper()
    return c[0:2], c[2:4], c[4:6]


def swift_rgb(color: str) -> str:
    r, g, b = hex_parts(color)
    return rf"0x{r}\s*/\s*255(\.0)?,\s*green:\s*0x{g}\s*/\s*255(\.0)?,\s*blue:\s*0x{b}\s*/\s*255"


def number(dimension: str) -> str:
    return re.sub(r"[a-z]+$", "", dimension)


digits = number(value("type.pairing-digits"))
card = number(value("radius.card"))
panel = number(value("radius.panel"))
wake_ms = number(value("motion.wake-timeout"))

# (file, description, regex that must match)
expectations = [
    ("ios-client/Sources/App/OynaBrand.swift", "accent.light", swift_rgb(value("accent.light"))),
    ("ios-client/Sources/App/OynaBrand.swift", "accent.dark", swift_rgb(value("accent.dark"))),
    ("macos-host/App/Sources/HostApp/Brand.swift", "accent.light", swift_rgb(value("accent.light"))),
    ("macos-host/App/Sources/HostApp/Brand.swift", "accent.dark", swift_rgb(value("accent.dark"))),
    ("android-client/app/src/main/res/values/colors_m3.xml", "accent.light",
     rf'name="m3_primary">{value("accent.light")}<'),
    ("android-client/app/src/main/res/values-night/colors_m3.xml", "accent.dark",
     rf'name="m3_primary">{value("accent.dark")}<'),
    ("android-client/app/src/main/res/values/colors.xml", "canvas.light",
     rf'name="brand_ivory">{value("canvas.light")}<'),
    ("ios-client/Sources/App/DevicesHome.swift", "type.pairing-digits", rf"OynaFont\.digits\(size: {digits}\)"),
    ("macos-host/App/Sources/HostApp/DevicesView.swift", "type.pairing-digits", rf"OynaFont\.digits\(size: {digits}\)"),
    ("macos-host/App/Sources/HostApp/Brand.swift", "radius.card", rf"static let card: CGFloat = {card}\b"),
    ("macos-host/App/Sources/HostApp/Brand.swift", "radius.panel", rf"static let panel: CGFloat = {panel}\b"),
    ("macos-host/App/Sources/HostApp/PromptPanel.swift", "type.pairing-digits", rf"OynaFont\.digits\(size: {digits}\)"),
    ("windows-app/Oyna.WinUI/PairingSheet.xaml", "type.pairing-digits", rf'FontSize="{digits}"'),
    ("android-client/app/src/main/java/oyna/abugeek/mobile/PairingSheet.kt", "type.pairing-digits", rf"TextAutoSize\.StepBased\(\d+\.sp, {digits}\.sp\)"),
    ("ios-client/Sources/App/DevicesHome.swift", "radius.card", rf"cornerRadius: {card}\b"),
    ("ios-client/Sources/App/OynaBrand.swift", "radius.card", rf"static let card: CGFloat = {card}\b"),
    ("ios-client/Sources/App/OynaBrand.swift", "radius.panel", rf"static let panel: CGFloat = {panel}\b"),
    ("android-client/app/src/main/java/oyna/abugeek/mobile/ConsoleStyle.kt", "radius.card", rf"CARD_RADIUS_DP = {card}f"),
    ("android-client/app/src/main/java/oyna/abugeek/mobile/ConsoleStyle.kt", "radius.panel", rf"PANEL_RADIUS_DP = {panel}f"),
    ("android-client/app/src/main/java/oyna/abugeek/mobile/ConnectActivity.kt", "motion.wake-timeout",
     "WAKE_TIMEOUT_MS = " + f"{int(wake_ms):_}".replace("_", "_?") + "L"),
]

for mode in ("light", "dark"):
    for role, key in (("canvas", "OynaCanvasBrush"), ("surface", "OynaSurfaceBrush"), ("text", "OynaTextPrimaryBrush"),
                      ("text-muted", "OynaTextMutedBrush"), ("accent", "OynaAccentBrush")):
        expectations.append(("windows-app/Oyna.WinUI/App.xaml", f"{role}.{mode}", None))

failures = []
xaml = (root / "windows-app/Oyna.WinUI/App.xaml").read_text(encoding="utf-8")
light_block, _, dark_block = xaml.partition('x:Key="Dark"')
for path, token, pattern in expectations:
    if pattern is None:
        role, mode = token.rsplit(".", 1)
        key = {"canvas": "OynaCanvasBrush", "surface": "OynaSurfaceBrush", "text": "OynaTextPrimaryBrush",
               "text-muted": "OynaTextMutedBrush", "accent": "OynaAccentBrush"}[role]
        block = light_block if mode == "light" else dark_block
        if not re.search(rf'x:Key="{key}"\s+Color="{value(token)}"', block, re.IGNORECASE):
            failures.append(f"{path}: {key} ({mode}) is not {value(token)}")
        continue
    text = (root / path).read_text(encoding="utf-8")
    if not re.search(pattern, text, re.IGNORECASE):
        failures.append(f"{path}: {token} should be {value(token)}")

# The apps carry copies of the brand font; each must be the same file.
fonts = root / "assets/brand/oyna/fonts"
for copy, original in (
    ("ios-client/Sources/Resources/Fonts/Onest-SemiBold.ttf", "Onest-SemiBold.ttf"),
    ("macos-host/App/Resources/Fonts/Onest-SemiBold.ttf", "Onest-SemiBold.ttf"),
    ("android-client/app/src/main/res/font/onest_semibold.ttf", "Onest-SemiBold.ttf"),
    ("windows-app/Oyna.WinUI/Assets/Fonts/Onest-Variable.ttf", "Onest[wght].ttf"),
):
    expectations.append((copy, "font", None))
    path = root / copy
    if not path.is_file() or path.read_bytes() != (fonts / original).read_bytes():
        failures.append(f"{copy}: not the same file as assets/brand/oyna/fonts/{original}")

if failures:
    print("Design tokens drifted:")
    for failure in failures:
        print("  " + failure)
    sys.exit(1)
print(f"Design tokens: {len(expectations)} checks match")
