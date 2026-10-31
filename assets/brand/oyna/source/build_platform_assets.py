"""Editable masters, print PDFs, colour tokens and per-platform icons for Oyna.

Usage (from this folder, after build_logo.py and build_app_icons.py):
    python build_platform_assets.py ..            # write into assets/brand/oyna
    python build_platform_assets.py .. --install  # also copy icons into the app projects

Everything is derived from build_logo.py, so a geometry or colour change there
flows through to every file here.
"""
import json
import os
import shutil
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import build_logo as L  # noqa: E402
from render import render_many, render_pdf  # noqa: E402

BRAND = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), ".."))
REPO = os.path.abspath(os.path.join(BRAND, "..", "..", ".."))
INSTALL = "--install" in sys.argv


def f(v):
    # 6 decimals: transforms must be exact (16/256 = 0.0625) or pixel-grid cuts blur.
    return f"{v:.6f}".rstrip("0").rstrip(".")


JOBS = []  # PNG render jobs: (svg, out, w, h)


def out(*parts):
    p = os.path.join(BRAND, *parts)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    return p


def write(path, text):
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write(text)


def png(svg_text, path, w, h=None):
    JOBS.append((svg_text, path, w, h or w))


def mark(d, fill, box_w, box_h, size, src=(0, 0, 256, 256), dx=0.0, dy=0.0):
    """Place artwork (viewBox `src`) centred in a box_w x box_h canvas, `size` wide."""
    sx, sy, sw, sh = src
    k = size / sw
    tx = (box_w - size) / 2 - sx * k + dx
    ty = (box_h - sh * k) / 2 - sy * k + dy
    return f'<path fill="{fill}" transform="translate({f(tx)} {f(ty)}) scale({f(k)})" d="{d}"/>'


def canvas(body, w, h, title="Oyna"):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {f(w)} {f(h)}" '
            f'width="{f(w)}" height="{f(h)}"><title>{title}</title>{body}</svg>\n')


MASTER_SRC = (36, 36, L.FRAME, L.FRAME)  # the master symbol's frame, without its margin


# ---------------------------------------------------------------- editable masters
INK_NS = 'xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape"'


def layer(name, body, hidden=False, tf=""):
    style = ' style="display:none"' if hidden else ""
    t = f' transform="{tf}"' if tf else ""
    lid = name.lower().replace(" ", "-")
    return (f'<g id="{lid}" inkscape:label="{name}" inkscape:groupmode="layer"{style}{t}>'
            f"{body}</g>")


def named_paths(parts, fill):
    return "".join(f'<path id="{n}" fill="{fill}" d="{d}"/>' for n, d in parts.items())


def construction(cut):
    lo, hi, t, g, r = cut
    m = L.C - g
    s = 'fill="none" stroke="#E5484D" stroke-width="0.5"'
    lines = [f'<rect x="{lo}" y="{lo}" width="{hi-lo}" height="{hi-lo}" {s}/>',
             f'<rect x="{f(lo+t)}" y="{f(lo+t)}" width="{f(hi-lo-2*t)}" height="{f(hi-lo-2*t)}" {s}/>',
             f'<line x1="{f(m)}" y1="0" x2="{f(m)}" y2="256" {s}/>',
             f'<line x1="{f(256-m)}" y1="0" x2="{f(256-m)}" y2="256" {s}/>',
             f'<circle cx="128" cy="128" r="{f(r)}" {s}/>',
             f'<line x1="0" y1="128" x2="256" y2="128" {s}/>',
             f'<line x1="128" y1="0" x2="128" y2="256" {s}/>']
    return "".join(lines)


def editable_symbol():
    parts = L.shutter_parts(*L.CUTS["master"])
    shutters = {k: v for k, v in parts.items() if k.startswith("shutter")}
    o = {k: v for k, v in parts.items() if k.startswith("o-")}
    body = (layer("Construction", construction(L.CUTS["master"]), hidden=True)
            + layer("Shutters", named_paths(shutters, L.INK))
            + layer("Centre O", named_paths(o, L.INK)))
    return (f'<svg xmlns="http://www.w3.org/2000/svg" {INK_NS} viewBox="0 0 256 256" width="256" height="256">'
            f"<title>Oyna symbol, editable master</title>{body}</svg>\n")


def wordmark_layer(dx, dy, fill):
    letters = "".join(f'<path id="letter-{k}" fill="{fill}" d="{d}"/>' for k, d in L.LETTERS.items())
    return layer("Wordmark", letters, tf=f"translate({f(dx)} {f(dy)})")


def clear_space(x, y, w, h):
    # 1 x frame thickness, at the lockup's scale
    c = L.CUTS["master"][2] * L.LOCKUP_SCALE
    s = 'fill="none" stroke="#E5484D" stroke-width="0.75" stroke-dasharray="3 3"'
    return f'<rect x="{f(x-c)}" y="{f(y-c)}" width="{f(w+2*c)}" height="{f(h+2*c)}" {s}/>'


def editable_horizontal():
    parts = L.shutter_parts(*L.CUTS["master"])
    sym = layer("Symbol", named_paths(parts, L.INK), tf=L.LOCKUP_TF)
    word = wordmark_layer(148 + L.LOCKUP_GAP, 0, L.NIGHT)
    guide = layer("Clear space", clear_space(0, 54, L.LW, 160), hidden=True)
    c = L.CUTS["master"][2] * L.LOCKUP_SCALE
    return (f'<svg xmlns="http://www.w3.org/2000/svg" {INK_NS} viewBox="{f(-c)} {f(54-c)} {f(L.LW+2*c)} {f(160+2*c)}" '
            f'width="{f(L.LW+2*c)}" height="{f(160+2*c)}"><title>Oyna horizontal lockup, editable master</title>'
            f"{guide}{sym}{word}</svg>\n")


def editable_stacked():
    parts = L.shutter_parts(*L.CUTS["master"])
    sym = layer("Symbol", named_paths(parts, L.INK), tf=f"translate({f(L.STACK_SX)} -36)")
    word = wordmark_layer(0, L.STACK_WORD_Y, L.NIGHT)
    h = L.D + L.STACK_WORD_Y
    return (f'<svg xmlns="http://www.w3.org/2000/svg" {INK_NS} viewBox="0 0 {f(L.WORD_W)} {f(h)}" '
            f'width="{f(L.WORD_W)}" height="{f(h)}"><title>Oyna stacked lockup, editable master</title>'
            f"{sym}{word}</svg>\n")


ICON_MARK = 0.48  # mark width as a share of the 1024 icon canvas (Apple layers)


def icon_layer_svg(names, fill="#FFFFFF"):
    parts = L.shutter_parts(*L.CUTS["master"])
    d = " ".join(parts[n] for n in names)
    return canvas(mark(d, fill, 1024, 1024, 1024 * ICON_MARK, MASTER_SRC), 1024, 1024)


def editable_app_icon():
    parts = L.shutter_parts(*L.CUTS["master"])
    k = 1024 * ICON_MARK / L.FRAME
    t = 512 - 128 * k
    tf = f"translate({f(t)} {f(t)}) scale({f(k)})"
    tile = '<rect id="tile" width="1024" height="1024" fill="' + L.INK + '"/>'
    body = (layer("Background", tile)
            + layer("Shutters", named_paths({n: parts[n] for n in ("shutter-left", "shutter-right")}, L.IVORY), tf=tf)
            + layer("Centre O", named_paths({n: parts[n] for n in ("o-left", "o-right")}, L.IVORY), tf=tf))
    return (f'<svg xmlns="http://www.w3.org/2000/svg" {INK_NS} viewBox="0 0 1024 1024" width="1024" height="1024">'
            f"<title>Oyna app icon, editable master (full bleed; each platform masks it)</title>{body}</svg>\n")


# ---------------------------------------------------------------- tokens
COLOURS = [
    ("firuza", L.INK, "Symbol on light backgrounds; app-icon tile"),
    ("firuza-light", L.TURQ_DARK, "Symbol on dark backgrounds"),
    ("firuza-mid", L.TURQ_MID, "Tile-less taskbar and tray icons that sit on light and dark"),
    ("night", L.NIGHT, "Wordmark on light backgrounds; dark canvas"),
    ("ivory", L.IVORY, "Wordmark on dark; mark on the turquoise tile"),
]


def tokens():
    data = {"oyna": {"color": {n: {"$type": "color", "$value": v, "$description": d} for n, v, d in COLOURS}}}
    css = ":root {\n" + "".join(f"  --oyna-{n}: {v}; /* {d} */\n" for n, v, d in COLOURS) + "}\n"
    return json.dumps(data, indent=2) + "\n", css


# ---------------------------------------------------------------- Apple: Icon Composer
def srgb(hex_):
    r, g, b = (int(hex_[i:i + 2], 16) / 255 for i in (1, 3, 5))
    return f"extended-srgb:{r:.5f},{g:.5f},{b:.5f},1.00000"


def apple_icon(dir_):
    assets = os.path.join(dir_, "Assets")
    if os.path.isdir(dir_):
        shutil.rmtree(dir_)
    os.makedirs(assets)
    write(os.path.join(assets, "centre-o.svg"), icon_layer_svg(["o-left", "o-right"]))
    write(os.path.join(assets, "shutters.svg"), icon_layer_svg(["shutter-left", "shutter-right"]))

    def glass_layer(image, name):
        return {
            "fill-specializations": [
                {"value": {"solid": srgb(L.IVORY)}},
                {"appearance": "dark", "value": {"solid": srgb(L.TURQ_DARK)}},
                {"appearance": "tinted", "value": {"solid": "extended-gray:1.00000,1.00000"}},
            ],
            "glass": True,
            "image-name": image,
            "name": name,
            "position": {"scale": 1, "translation-in-points": [0, 0]},
        }

    def group(image, name):
        return {"layers": [glass_layer(image, name)],
                "shadow": {"kind": "neutral", "opacity": 0.5},
                "specular": True,
                "translucency": {"enabled": True, "value": 0.4}}

    doc = {
        "fill-specializations": [
            {"value": {"automatic-gradient": srgb(L.INK)}},
            {"appearance": "dark", "value": "system-dark"},
        ],
        # First group is in front: the O floats above the shutters.
        "groups": [group("centre-o.svg", "centre-o"), group("shutters.svg", "shutters")],
        "supported-platforms": {"circles": ["watchOS"], "squares": "shared"},
    }
    write(os.path.join(dir_, "icon.json"), json.dumps(doc, indent=2) + "\n")


# ---------------------------------------------------------------- Android
def android_notification():
    k = 20 / 256  # 20 dp live area inside the 24 dp icon
    return ('<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
            '    android:width="24dp" android:height="24dp"\n'
            '    android:viewportWidth="24" android:viewportHeight="24">\n'
            '    <!-- Oyna mark, 24-px grid cut (assets/brand/oyna/source/build_logo.py). Status-bar icons use alpha only. -->\n'
            f'    <group android:scaleX="{f(k)}" android:scaleY="{f(k)}" android:translateX="2" android:translateY="2">\n'
            f'        <path android:fillColor="#FFFFFFFF" android:pathData="{L.SMALL24}"/>\n'
            "    </group>\n</vector>\n")


def android_assets():
    with open(os.path.join(BRAND, "app-icons", "app-icon-square.svg"), encoding="utf-8") as fh:
        square = fh.read()
    png(square, out("platforms", "android", "play-store-icon-512.png"), 512)
    # Feature graphic: ivory horizontal lockup on firuza, 1024 x 500.
    lw = 560
    k = lw / L.LW
    tx, ty = (1024 - lw) / 2, (500 - 160 * k) / 2 - 54 * k
    lock = (L.symbol(L.SYMBOL, L.IVORY, L.LOCKUP_TF) + L.wordmark(148 + L.LOCKUP_GAP, 0, L.IVORY))
    fg = canvas(f'<rect width="1024" height="500" fill="{L.INK}"/>'
                f'<g transform="translate({f(tx)} {f(ty)}) scale({f(k)})">{lock}</g>', 1024, 500)
    write(out("platforms", "android", "feature-graphic.svg"), fg)
    png(fg, out("platforms", "android", "feature-graphic-1024x500.png"), 1024, 500)
    write(out("platforms", "android", "ic_stat_orchardpane.xml"), android_notification())


# ---------------------------------------------------------------- Windows (MSIX / Store)
def cut_for(px):
    """Pixel-grid cut that lands on whole pixels at this size."""
    if px % 16 == 0:
        return L.SMALL, (0, 0, 256, 256)
    if px % 24 == 0:
        return L.SMALL24, (0, 0, 256, 256)
    return L.SYMBOL, MASTER_SRC


def windows_assets():
    d = ("platforms", "windows", "msix")
    # Taskbar / Start list icons. Unplated = dark theme, lightunplated = light theme.
    for px in (16, 24, 32, 48, 256):
        path, src = cut_for(px) if px <= 48 else (L.SYMBOL, MASTER_SRC)
        for suffix, fill in (("", L.TURQ_MID), ("_altform-unplated", L.TURQ_DARK),
                             ("_altform-lightunplated", L.INK)):
            png(canvas(mark(path, fill, px, px, px, src), px, px),
                out(*d, f"Square44x44Logo.targetsize-{px}{suffix}.png"), px)

    def tile(name, w, h, share, fill=L.TURQ_MID, bg=None):
        for scale in (100, 200, 400):
            W, H = round(w * scale / 100), round(h * scale / 100)
            size = min(W, H) * share
            back = f'<rect width="{W}" height="{H}" fill="{bg}"/>' if bg else ""
            png(canvas(back + mark(L.SYMBOL, fill, W, H, size, MASTER_SRC), W, H),
                out(*d, f"{name}.scale-{scale}.png"), W, H)

    tile("Square44x44Logo", 44, 44, 0.75)
    tile("Square71x71Logo", 71, 71, 0.5)
    tile("Square150x150Logo", 150, 150, 0.42)
    tile("Wide310x150Logo", 310, 150, 0.42)
    tile("Square310x310Logo", 310, 310, 0.42)
    tile("StoreLogo", 50, 50, 0.56, fill=L.IVORY, bg=L.INK)
    tile("SplashScreen", 620, 300, 0.36, fill=L.IVORY)
    write(out(*d, "AppxManifest-VisualElements.xml"),
          "<!-- Paste into Package.appxmanifest under <Application>. Assets live in Assets/. -->\n"
          "<uap:VisualElements DisplayName=\"Oyna\" Description=\"Oyna\"\n"
          "    BackgroundColor=\"transparent\"\n"
          "    Square150x150Logo=\"Assets\\Square150x150Logo.png\"\n"
          "    Square44x44Logo=\"Assets\\Square44x44Logo.png\">\n"
          "  <uap:DefaultTile Wide310x150Logo=\"Assets\\Wide310x150Logo.png\"\n"
          "      Square71x71Logo=\"Assets\\Square71x71Logo.png\"\n"
          "      Square310x310Logo=\"Assets\\Square310x310Logo.png\"/>\n"
          f"  <uap:SplashScreen Image=\"Assets\\SplashScreen.png\" BackgroundColor=\"{L.INK}\"/>\n"
          "</uap:VisualElements>\n"
          "<!-- In <Properties>: <Logo>Assets\\StoreLogo.png</Logo> -->\n")


# ---------------------------------------------------------------- Linux (freedesktop hicolor)
def linux_assets():
    with open(os.path.join(BRAND, "app-icons", "app-icon-desktop.svg"), encoding="utf-8") as fh:
        desktop = fh.read()
    base = ("platforms", "linux", "hicolor")
    for px in (16, 22, 24, 32, 48, 64, 128, 256, 512):
        target = out(*base, f"{px}x{px}", "apps", "oyna.png")
        if px <= 32:  # too small for the tile: tile-less mark on the pixel grid
            path, src = cut_for(px)
            png(canvas(mark(path, L.TURQ_MID, px, px, px, src), px, px), target, px)
        else:
            png(desktop, target, px)
    write(out(*base, "scalable", "apps", "oyna.svg"), desktop)
    write(out(*base, "symbolic", "apps", "oyna-symbolic.svg"),
          canvas(mark(L.SMALL, "#2E3436", 16, 16, 16), 16, 16, "Oyna symbolic"))


ICO_PARTS = []  # (size, png path) for icon.ico


def windows_ico_parts():
    """16/24/32: tile-less pixel-grid cuts in Firuza mid (readable on light and dark
    taskbars); 48/64/256: the rounded tile."""
    with open(os.path.join(BRAND, "app-icons", "app-icon-desktop.svg"), encoding="utf-8") as fh:
        desktop = fh.read()
    for px in (16, 24, 32, 48, 64, 256):
        p = out("platforms", "windows", "ico-parts", f"{px}.png")
        if px <= 32:
            path, src = cut_for(px)
            png(canvas(mark(path, L.TURQ_MID, px, px, px, src), px, px), p, px)
        else:
            png(desktop, p, px)
        ICO_PARTS.append((px, p))


def write_ico(path):
    import struct
    datas = [open(p, "rb").read() for _, p in ICO_PARTS]
    offset = 6 + 16 * len(datas)
    entries = b""
    for (px, _), data in zip(ICO_PARTS, datas):
        entries += struct.pack("<BBBBHHII", px % 256, px % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    with open(path, "wb") as fh:
        fh.write(struct.pack("<HHH", 0, 1, len(datas)) + entries + b"".join(datas))


# ---------------------------------------------------------------- install into app projects
def install():
    apple = os.path.join(BRAND, "platforms", "apple", "AppIcon.icon")
    targets = [
        (os.path.join(BRAND, "platforms", "windows", "icon.ico"),
         os.path.join(REPO, "src-tauri", "icons", "icon.ico")),
        (apple, os.path.join(REPO, "docs", "ios-client", "Sources", "Resources", "AppIcon.icon")),
        (apple, os.path.join(REPO, "src-tauri", "icons", "AppIcon.icon")),
        (os.path.join(BRAND, "platforms", "android", "ic_stat_orchardpane.xml"),
         os.path.join(REPO, "android-client", "app", "src", "main", "res", "drawable", "ic_stat_orchardpane.xml")),
    ]
    icns = os.path.join(BRAND, "platforms", "apple", "AppIcon.icns")  # built on a Mac, see README
    if os.path.isfile(icns):
        targets.append((icns, os.path.join(REPO, "src-tauri", "icons", "icon.icns")))
    for src, dst in targets:
        if os.path.isdir(src):
            if os.path.isdir(dst):
                shutil.rmtree(dst)
            shutil.copytree(src, dst)
        else:
            shutil.copyfile(src, dst)
        print("installed", os.path.relpath(dst, REPO))


def main():
    write(out("editable", "oyna-symbol-layers.svg"), editable_symbol())
    write(out("editable", "oyna-horizontal-layers.svg"), editable_horizontal())
    write(out("editable", "oyna-stacked-layers.svg"), editable_stacked())
    write(out("editable", "oyna-app-icon-layers.svg"), editable_app_icon())

    tj, tc = tokens()
    write(out("tokens", "oyna-colors.tokens.json"), tj)
    write(out("tokens", "oyna-colors.css"), tc)

    for name, w, h in (("oyna-horizontal", L.LW, 160), ("oyna-horizontal-black", L.LW, 160),
                       ("oyna-stacked", L.WORD_W, L.D + L.STACK_WORD_Y),
                       ("oyna-symbol", 256, 256), ("oyna-symbol-black", 256, 256),
                       ("oyna-horizontal-reversed", L.LW, 160)):
        with open(os.path.join(BRAND, f"{name}.svg"), encoding="utf-8") as fh:
            render_pdf(fh.read(), out("print", f"{name}.pdf"), w, h)

    apple_icon(os.path.join(BRAND, "platforms", "apple", "AppIcon.icon"))
    android_assets()
    windows_assets()
    linux_assets()
    windows_ico_parts()
    render_many(JOBS)
    print(f"rendered {len(JOBS)} PNGs")
    write_ico(out("platforms", "windows", "icon.ico"))
    if INSTALL:
        install()


if __name__ == "__main__":
    main()
