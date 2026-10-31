"""Generate Oyna concept SVGs (symbols + lockups)."""
import math
import os
import sys

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
C = 128.0


def f(v):
    return f"{v:.2f}".rstrip("0").rstrip(".")


def svg(body, w=256, h=256, title="Oyna"):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" '
            f'width="{w}" height="{h}"><title>{title}</title>{body}</svg>\n')


# ---------- A: Calm — still mirror ----------
def calm():
    r = 100.0

    def hw(y):
        return math.sqrt(max(r * r - (y - C) ** 2, 0))

    top_base = 122.0
    p = [f'M{f(C-hw(top_base))},{f(top_base)} A{f(r)},{f(r)} 0 0 1 {f(C+hw(top_base))},{f(top_base)} Z']
    bands = [(136, 166), (177, 195), (205, 216)]
    for y0, y1 in bands:
        a, b = hw(y0), hw(y1)
        if b < 0.5:
            p.append(f'M{f(C-a)},{y0} H{f(C+a)} A{f(r)},{f(r)} 0 0 1 {f(C-a)},{y0} Z')
        else:
            p.append(f'M{f(C-a)},{y0} H{f(C+a)} A{f(r)},{f(r)} 0 0 1 {f(C+b)},{y1} '
                     f'H{f(C-b)} A{f(r)},{f(r)} 0 0 1 {f(C-a)},{y0} Z')
    return f'<path fill="#000" transform="translate(0 5)" d="{" ".join(p)}"/>'


# ---------- B: Fast — shifted slice ----------
def fast():
    r = 94.0
    ang = math.radians(30)
    d = (math.cos(ang), -math.sin(ang))           # cut direction, rising right
    n_up = (-math.sin(ang), -math.cos(ang))       # normal toward upper half
    p1 = (C - r * d[0], C - r * d[1])
    p2 = (C + r * d[0], C + r * d[1])
    shift, gap = 13.0, 5.0
    out = []
    for sgn, sweep in ((1, 0), (-1, 1)):
        tx = sgn * (shift * d[0] + gap * n_up[0])
        ty = sgn * (shift * d[1] + gap * n_up[1])
        a = (p1[0] + tx, p1[1] + ty)
        b = (p2[0] + tx, p2[1] + ty)
        out.append(f'M{f(a[0])},{f(a[1])} L{f(b[0])},{f(b[1])} '
                   f'A{f(r)},{f(r)} 0 1 {sweep} {f(a[0])},{f(a[1])} Z')
    return f'<path fill="#000" d="{" ".join(out)}"/>'


# ---------- C: Trust — paired brackets on a brick grid ----------
def trust():
    lo, hi, t, g = 36.0, 220.0, 46.0, 5.0
    m = C - g  # left half ends here; right half mirrors it
    left = f"M{f(lo)},{f(lo)} H{f(m)} V{f(lo+t)} H{f(lo+t)} V{f(hi-t)} H{f(m)} V{f(hi)} H{f(lo)} Z"
    right = f"M{f(256-lo)},{f(lo)} H{f(256-m)} V{f(lo+t)} H{f(256-lo-t)} V{f(hi-t)} H{f(256-m)} V{f(hi)} H{f(256-lo)} Z"
    r = 28.0  # centre O, split between the two halves
    dy = math.sqrt(r * r - (C - m) ** 2)
    k1 = f"M{f(m)},{f(C-dy)} A{f(r)},{f(r)} 0 1 0 {f(m)},{f(C+dy)} Z"
    k2 = f"M{f(256-m)},{f(C-dy)} A{f(r)},{f(r)} 0 1 1 {f(256-m)},{f(C+dy)} Z"
    return f'<path fill="#000" d="{left} {right} {k1} {k2}"/>'


# ---------- D: Warm — window that blooms ----------
def warm():
    r, tip = 40.0, 13.0
    dist = tip + r * math.sqrt(2)  # tangents land exactly on 0/90 degrees
    dd = dist - tip
    beta = math.acos(r / dd)
    paths = []
    for k in range(4):
        th = math.radians(45 + 90 * k)            # diagonal petals
        u = (math.cos(th), math.sin(th))          # outward unit
        cc = (C + dist * u[0], C + dist * u[1])
        tp = (C + tip * u[0], C + tip * u[1])
        v = (-u[0], -u[1])                        # circle centre -> tip
        def rot(vec, a):
            return (vec[0] * math.cos(a) - vec[1] * math.sin(a),
                    vec[0] * math.sin(a) + vec[1] * math.cos(a))
        pa = rot(v, beta)
        pb = rot(v, -beta)
        A = (cc[0] + r * pa[0], cc[1] + r * pa[1])
        B = (cc[0] + r * pb[0], cc[1] + r * pb[1])
        paths.append(f'M{f(tp[0])},{f(tp[1])} L{f(A[0])},{f(A[1])} '
                     f'A{f(r)},{f(r)} 0 1 1 {f(B[0])},{f(B[1])} Z')
    return f'<path fill="#000" d="{" ".join(paths)}"/>'


# ---------- wordmark "oyna" (geometric, stroked, outlined later) ----------
SW = 20
WORD_W = 412


def wordmark(x0=0.0, y0=0.0):
    top, base, desc = 88, 168, 214
    o = f'<circle cx="{x0+50}" cy="{y0+128}" r="40"/>'
    y = (f'<path d="M{x0+120},{y0+top} L{x0+158},{y0+base-2} '
         f'M{x0+194},{y0+top} L{x0+146},{y0+desc}"/>')
    n = (f'<path d="M{x0+226},{y0+base} V{y0+124} '
         f'A36,36 0 0 1 {x0+298},{y0+124} V{y0+base}"/>')
    a = (f'<circle cx="{x0+362}" cy="{y0+128}" r="40"/>'
         f'<path d="M{x0+402},{y0+top} V{y0+base}"/>')
    return (f'<g fill="none" stroke="#000" stroke-width="{SW}" '
            f'stroke-linecap="round" stroke-linejoin="round">{o}{y}{n}{a}</g>')


def lockup(sym):
    s = 0.8
    sym_px = 256 * s
    gap = 34
    wx = sym_px + gap
    w = int(wx + WORD_W + 20)
    body = (f'<g transform="translate(0 {f((256-sym_px)/2)}) scale({s})">{sym}</g>'
            + wordmark(wx, 0))
    return svg(body, w=w, h=256)


concepts = {"a-calm": calm(), "b-fast": fast(), "c-trust": trust(), "d-warm": warm()}
for name, body in concepts.items():
    with open(os.path.join(OUT, f"{name}-symbol.svg"), "w") as fh:
        fh.write(svg(body))
    with open(os.path.join(OUT, f"{name}-lockup.svg"), "w") as fh:
        fh.write(lockup(body))
print("ok")
