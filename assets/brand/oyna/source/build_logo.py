"""Oyna logo geometry and master artwork.

This file is the single source of truth for the logo. Change a number here, then
run the build scripts in order (see README.md in this folder):

    python build_logo.py ..            # logo masters into assets/brand/oyna
    python build_app_icons.py .. ../app-icons
    python build_platform_assets.py .. # editable layered master, print PDFs,
                                       # tokens, Apple/Android/Windows/Linux icons

Other scripts import this module for the geometry and colours.
"""
import math
import os
import sys

C = 128.0

# ---------- colours ----------
INK = "#0E7872"        # Firuza: symbol on light, app-icon tile
TURQ_DARK = "#55C6BE"  # Firuza light: symbol on dark
TURQ_MID = "#138C84"   # Firuza mid: tile-less taskbar icons (~4:1 on light and dark)
NIGHT = "#0C141D"      # wordmark on light, dark canvas
IVORY = "#F4EFE6"      # wordmark on dark, mark on the turquoise tile


def f(v):
    return f"{v:.3f}".rstrip("0").rstrip(".")


def svg(body, w, h, title="Oyna logo", y0=0.0):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 {f(y0)} {f(w)} {f(h)}" '
            f'width="{f(w)}" height="{f(h)}"><title>{title}</title>{body}</svg>\n')


# ---------- symbol: Twin Shutters ----------
def shutter_parts(lo, hi, t, g, r):
    """Two mirror-image halves of a square frame, each holding half of a centre O.

    lo/hi: frame edges in a 256-unit square; t: frame thickness;
    g: half the seam width; r: radius of the centre O.
    Returns the four shapes by name, so tools can keep them as separate layers.
    """
    m = C - g
    left = (f"M{f(lo)},{f(lo)} H{f(m)} V{f(lo+t)} H{f(lo+t)} V{f(hi-t)} "
            f"H{f(m)} V{f(hi)} H{f(lo)} Z")
    right = (f"M{f(256-lo)},{f(lo)} V{f(hi)} H{f(256-m)} V{f(hi-t)} H{f(256-lo-t)} "
             f"V{f(lo+t)} H{f(256-m)} V{f(lo)} Z")
    dy = math.sqrt(r * r - (C - m) ** 2)
    o_left = f"M{f(m)},{f(C-dy)} V{f(C+dy)} A{f(r)},{f(r)} 0 1 1 {f(m)},{f(C-dy)} Z"
    o_right = f"M{f(256-m)},{f(C-dy)} A{f(r)},{f(r)} 0 1 1 {f(256-m)},{f(C+dy)} Z"
    return {"shutter-left": left, "shutter-right": right, "o-left": o_left, "o-right": o_right}


def shutters(*args):
    return " ".join(shutter_parts(*args).values())


U24 = 256 / 24
CUTS = {
    # name: (lo, hi, thickness, half-seam, O radius)
    "master": (36, 220, 46, 6, 30),
    "small16": (0, 256, 48, 16, 48),                 # 16-px grid: 3 px frame, 2 px seam, 6 px O
    "small24": (0, 256, 4 * U24, 1 * U24, 5 * U24),  # 24-px grid: 4 px frame, 2 px seam, 10 px O
    "reversed": (37, 219, 44, 7, 29),                # thinned for light-on-dark
}
SYMBOL = shutters(*CUTS["master"])
SMALL = shutters(*CUTS["small16"])
SMALL24 = shutters(*CUTS["small24"])
REVERSED = shutters(*CUTS["reversed"])
FRAME = 184.0  # master frame width (220 - 36)

# ---------- wordmark "oyna": geometric, flat terminals, outlined ----------
W = 20.0                        # stroke weight
T, B, D = 86.0, 170.0, 214.0    # x-height top, baseline, descender
RO, RI = 43.0, 23.0             # bowl outer / inner radius


def ring(cx, cy=128.0, ro=RO, ri=RI):
    # outer clockwise, inner counter-clockwise -> nonzero hole
    return (f"M{f(cx)},{f(cy-ro)} A{f(ro)},{f(ro)} 0 1 1 {f(cx)},{f(cy+ro)} "
            f"A{f(ro)},{f(ro)} 0 1 1 {f(cx)},{f(cy-ro)} Z "
            f"M{f(cx)},{f(cy-ri)} A{f(ri)},{f(ri)} 0 1 0 {f(cx)},{f(cy+ri)} "
            f"A{f(ri)},{f(ri)} 0 1 0 {f(cx)},{f(cy-ri)} Z")


def rect(x0, y0, x1, y1):
    return f"M{f(x0)},{f(y0)} H{f(x1)} V{f(y1)} H{f(x0)} Z"


def letter_y(x):
    k = 0.33
    h = W / math.cos(math.atan(k)) / 2  # half horizontal thickness
    r_top = x + 70
    r_at = lambda yy: r_top - (yy - T) * k
    vx = r_at(B)
    l_top = vx - (B - T) * k
    right = (f"M{f(r_top-h)},{f(T)} H{f(r_top+h)} L{f(r_at(D)+h)},{f(D)} "
             f"H{f(r_at(D)-h)} Z")
    left = (f"M{f(l_top-h)},{f(T)} H{f(l_top+h)} L{f(vx+h)},{f(B)} H{f(vx-h)} Z")
    return f"{right} {left}"


def letter_n(x):
    ro = 38.0
    ri = ro - W
    acy = T + ro - 1  # 1-unit overshoot on the arch
    arch = (f"M{f(x)},{f(acy)} A{f(ro)},{f(ro)} 0 0 1 {f(x+2*ro)},{f(acy)} V{f(B)} "
            f"H{f(x+2*ro-W)} V{f(acy)} A{f(ri)},{f(ri)} 0 0 0 {f(x+W)},{f(acy)} "
            f"V{f(B)} H{f(x)} Z")
    return f"{rect(x, T, x+W, B)} {arch}"


def letter_a(x):
    return f"{ring(x+RO)} {rect(x+2*RO-W, T, x+2*RO, B)}"


WORD_W = 346.0
LETTERS = {"o": ring(RO), "y": letter_y(80), "n": letter_n(173), "a": letter_a(260)}


def wordmark(dx=0.0, dy=0.0, fill="#000"):
    d = " ".join(LETTERS.values())
    return f'<path fill="{fill}" transform="translate({f(dx)} {f(dy)})" d="{d}"/>'


def symbol(d, fill="#000", tf=""):
    t = f' transform="{tf}"' if tf else ""
    return f'<path fill="{fill}"{t} d="{d}"/>'


# ---------- lockups ----------
LOCKUP_SCALE = 148 / FRAME          # symbol frame is 148 tall in the horizontal lockup
LOCKUP_GAP = 40                     # symbol to wordmark
LOCKUP_TF = (f"translate({f(-36*LOCKUP_SCALE)} {f(128-128*LOCKUP_SCALE)}) "
             f"scale({f(LOCKUP_SCALE)})")
LW = 148 + LOCKUP_GAP + WORD_W


def horizontal(sym_d, sym_fill, word_fill, bg=None):
    body = ""
    if bg:
        body += f'<rect y="54" width="{f(LW)}" height="160" fill="{bg}"/>'
    body += symbol(sym_d, sym_fill, LOCKUP_TF) + wordmark(148 + LOCKUP_GAP, 0, word_fill)
    return svg(body, LW, 160, y0=54)


STACK_SX = (WORD_W - FRAME) / 2 - 36
STACK_WORD_Y = FRAME + 44 - T       # 44-unit gap under the symbol


def stacked(sym_d, sym_fill, word_fill):
    body = (symbol(sym_d, sym_fill, f"translate({f(STACK_SX)} -36)")
            + wordmark(0, STACK_WORD_Y, word_fill))
    return svg(body, WORD_W, D + STACK_WORD_Y)


def main(out):
    os.makedirs(out, exist_ok=True)

    def write(name, content):
        with open(os.path.join(out, name), "w", encoding="utf-8") as fh:
            fh.write(content)

    write("oyna-symbol.svg", svg(symbol(SYMBOL, INK), 256, 256))
    write("oyna-symbol-black.svg", svg(symbol(SYMBOL), 256, 256))
    write("oyna-symbol-small.svg", svg(symbol(SMALL, INK), 256, 256, "Oyna logo, small sizes"))
    write("oyna-symbol-24px.svg", svg(symbol(SMALL24, INK), 256, 256, "Oyna logo, 24 px"))
    write("oyna-symbol-reversed.svg", svg(symbol(REVERSED, TURQ_DARK), 256, 256, "Oyna logo, on dark"))
    write("oyna-symbol-ivory.svg", svg(symbol(SYMBOL, IVORY), 256, 256))
    write("oyna-wordmark.svg", svg(wordmark(0, -76, INK), WORD_W, 140, "Oyna wordmark"))

    write("oyna-horizontal.svg", horizontal(SYMBOL, INK, NIGHT))
    write("oyna-horizontal-black.svg", horizontal(SYMBOL, "#000", "#000"))
    write("oyna-horizontal-reversed.svg", horizontal(REVERSED, TURQ_DARK, IVORY))
    write("oyna-horizontal-reversed-preview.svg", horizontal(REVERSED, TURQ_DARK, IVORY, NIGHT))
    write("oyna-horizontal-ivory.svg", horizontal(SYMBOL, IVORY, IVORY))

    write("oyna-stacked.svg", stacked(SYMBOL, INK, NIGHT))
    write("oyna-stacked-reversed.svg", stacked(REVERSED, TURQ_DARK, IVORY))
    write("oyna-stacked-ivory.svg", stacked(SYMBOL, IVORY, IVORY))
    print("logo masters ok")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), ".."))
