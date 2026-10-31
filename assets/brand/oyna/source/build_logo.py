"""Oyna final artwork: symbol, small cut, reversed cut, outlined wordmark, lockups."""
import math
import os
import sys

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
C = 128.0
INK = "#0E7872"      # firuza turquoise (brand)
IVORY = "#F4EFE6"    # ganch ivory
NIGHT = "#0C141D"    # samarkand night
TURQ_DARK = "#55C6BE"  # turquoise for dark backgrounds


def f(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


def svg(body, w, h, title="Oyna logo", y0=0.0):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 {f(y0)} {f(w)} {f(h)}" '
            f'width="{f(w)}" height="{f(h)}"><title>{title}</title>{body}</svg>\n')


def shutters(lo, hi, t, g, r):
    """Two mirror-image halves of a square frame, each holding half of a centre O."""
    m = C - g
    left = (f"M{f(lo)},{f(lo)} H{f(m)} V{f(lo+t)} H{f(lo+t)} V{f(hi-t)} "
            f"H{f(m)} V{f(hi)} H{f(lo)} Z")
    right = (f"M{f(256-lo)},{f(lo)} V{f(hi)} H{f(256-m)} V{f(hi-t)} H{f(256-lo-t)} "
             f"V{f(lo+t)} H{f(256-m)} V{f(lo)} Z")
    dy = math.sqrt(r * r - (C - m) ** 2)
    k1 = f"M{f(m)},{f(C-dy)} V{f(C+dy)} A{f(r)},{f(r)} 0 1 1 {f(m)},{f(C-dy)} Z"
    k2 = f"M{f(256-m)},{f(C-dy)} A{f(r)},{f(r)} 0 1 1 {f(256-m)},{f(C+dy)} Z"
    return f"{left} {right} {k1} {k2}"


SYMBOL = shutters(36, 220, 46, 6, 30)        # master
SMALL = shutters(0, 256, 48, 16, 48)         # full-bleed 16-px grid cut (1 px = 16 units)
REVERSED = shutters(37, 219, 44, 7, 29)      # thinned for light-on-dark

# ---------- wordmark "oyna": geometric, flat terminals, outlined ----------
W = 20.0
T, B, D = 86.0, 170.0, 214.0
RO, RI = 43.0, 23.0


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


def wordmark(dx=0.0, dy=0.0, fill="#000"):
    d = " ".join([ring(RO), letter_y(80), letter_n(173), letter_a(260)])
    return f'<path fill="{fill}" transform="translate({f(dx)} {f(dy)})" d="{d}"/>'


def symbol(d, fill="#000", tf=""):
    t = f' transform="{tf}"' if tf else ""
    return f'<path fill="{fill}"{t} d="{d}"/>'


def write(name, content):
    with open(os.path.join(OUT, name), "w", encoding="utf-8") as fh:
        fh.write(content)


# symbol masters
write("oyna-symbol.svg", svg(symbol(SYMBOL, INK), 256, 256))
write("oyna-symbol-black.svg", svg(symbol(SYMBOL), 256, 256))
write("oyna-symbol-small.svg", svg(symbol(SMALL, INK), 256, 256, "Oyna logo, small sizes"))
write("oyna-symbol-reversed.svg", svg(symbol(REVERSED, TURQ_DARK), 256, 256, "Oyna logo, on dark"))
write("oyna-wordmark.svg", svg(wordmark(-0.0, -76, INK), WORD_W, 140, "Oyna wordmark"))

# horizontal lockup: frame 148 tall, centred on the x-height
s = 148 / 184
tf = f"translate({f(-36*s)} {f(128-128*s)}) scale({f(s)})"
gap = 40
LW = 148 + gap + WORD_W


def horizontal(sym_d, sym_fill, word_fill, bg=None):
    body = ""
    if bg:
        body += f'<rect y="54" width="{f(LW)}" height="160" fill="{bg}"/>'
    body += symbol(sym_d, sym_fill, tf) + wordmark(148 + gap, 0, word_fill)
    return svg(body, LW, 160, y0=54)


write("oyna-horizontal.svg", horizontal(SYMBOL, INK, NIGHT))
write("oyna-horizontal-black.svg", horizontal(SYMBOL, "#000", "#000"))
write("oyna-horizontal-reversed.svg", horizontal(REVERSED, TURQ_DARK, IVORY))
write("oyna-horizontal-reversed-preview.svg", horizontal(REVERSED, TURQ_DARK, IVORY, NIGHT))

# stacked lockup
SW_ = WORD_W
sx = (SW_ - 184) / 2 - 36
sy_word = 184 + 44 - T


def stacked(sym_d, sym_fill, word_fill):
    body = symbol(sym_d, sym_fill, f"translate({f(sx)} -36)") + wordmark(0, sy_word, word_fill)
    return svg(body, SW_, D + sy_word)


write("oyna-stacked.svg", stacked(SYMBOL, INK, NIGHT))
write("oyna-stacked-reversed.svg", stacked(REVERSED, TURQ_DARK, IVORY))

# on-tile artwork for mockups (ivory on turquoise)
write("oyna-symbol-ivory.svg", svg(symbol(SYMBOL, IVORY), 256, 256))
write("oyna-stacked-ivory.svg", stacked(SYMBOL, IVORY, IVORY))
print("ok")
