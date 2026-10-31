"""Build the 1024-px app-icon masters from the Oyna symbol.

Usage: python build_app_icons.py <brand-dir> <out-dir>
  <brand-dir> holds oyna-symbol.svg (from build_logo.py).
Writes:
  app-icon-macos.svg    padded rounded tile on Apple's 1024 grid (824 tile)
  app-icon-desktop.svg  near full-size rounded tile for Windows / Linux
  app-icon-square.svg   full-bleed square for iOS and Android (the OS masks it)
"""
import os
import re
import sys

BRAND, OUT = sys.argv[1], sys.argv[2]
TILE = "#0E7872"
MARK = "#F4EFE6"

with open(os.path.join(BRAND, "oyna-symbol.svg"), encoding="utf-8") as fh:
    SYMBOL_D = re.search(r' d="([^"]+)"', fh.read()).group(1)

FRAME = 184.0  # symbol frame width in its 256-unit canvas


def f(v):
    return f"{v:.3f}".rstrip("0").rstrip(".")


def icon(tile_x, tile_w, radius, mark_w):
    s = mark_w / FRAME
    t = 512 - 128 * s
    tile = (f'<rect x="{f(tile_x)}" y="{f(tile_x)}" width="{f(tile_w)}" height="{f(tile_w)}" '
            f'rx="{f(radius)}" fill="{TILE}"/>')
    mark = (f'<path fill="{MARK}" transform="translate({f(t)} {f(t)}) scale({f(s)})" '
            f'd="{SYMBOL_D}"/>')
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024" '
            f'width="1024" height="1024"><title>Oyna</title>{tile}{mark}</svg>\n')


os.makedirs(OUT, exist_ok=True)
icons = {
    "app-icon-macos.svg": icon(100, 824, 185, 824 * 0.5),
    "app-icon-desktop.svg": icon(40, 944, 212, 944 * 0.5),
    "app-icon-square.svg": icon(0, 1024, 0, 1024 * 0.4),  # fits the Android circle mask
}
for name, svg in icons.items():
    with open(os.path.join(OUT, name), "w", encoding="utf-8") as fh:
        fh.write(svg)
print("ok")
