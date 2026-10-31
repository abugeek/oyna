"""Render SVG to PNG/PDF with headless Chrome or Edge (no Python dependencies).

    from render import render_png, render_pdf
    render_png(svg_text, "out.png", 512)            # square, transparent
    render_png(svg_text, "out.png", 1024, 500)      # exact width x height
    render_pdf(svg_text, "out.pdf", 534, 160)       # vector PDF, size in points
"""
import os
import shutil
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

CANDIDATES = [
    os.environ.get("CHROME", ""),
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "google-chrome", "chromium", "chromium-browser", "microsoft-edge",
]


def find_browser():
    for c in CANDIDATES:
        if not c:
            continue
        if os.path.isfile(c):
            return c
        found = shutil.which(c)
        if found:
            return found
    raise RuntimeError("Chrome or Edge not found; set the CHROME environment variable")


BROWSER = None


def _run(args, expect, timeout=60):
    global BROWSER
    BROWSER = BROWSER or find_browser()
    profile = tempfile.mkdtemp(prefix="oyna-render-")
    try:
        for attempt in range(3):
            cmd = [BROWSER, "--headless=new", "--disable-gpu", "--hide-scrollbars",
                   "--no-first-run", "--no-default-browser-check",
                   f"--user-data-dir={profile}", *args]
            subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           timeout=timeout, check=False)
            if os.path.isfile(expect) and os.path.getsize(expect) > 0:
                return
            time.sleep(0.5 * (attempt + 1))
        raise RuntimeError(f"browser produced no file: {expect}")
    finally:
        shutil.rmtree(profile, ignore_errors=True)


def _page(svg_text, w, h, extra_css=""):
    return ("<!doctype html><html><head><meta charset='utf-8'><style>"
            f"html,body{{margin:0;padding:0;background:transparent;width:{w}px;height:{h}px;overflow:hidden}}"
            f"svg{{display:block;width:{w}px;height:{h}px}}{extra_css}</style></head>"
            f"<body>{svg_text}</body></html>")


def render_png(svg_text, out, w, h=None):
    """Fit the SVG's viewBox exactly into a w x h transparent PNG."""
    h = h or w
    out = os.path.abspath(out)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    if os.path.exists(out):
        os.remove(out)
    with tempfile.TemporaryDirectory() as tmp:
        page = os.path.join(tmp, "page.html")
        with open(page, "w", encoding="utf-8") as fh:
            fh.write(_page(svg_text, w, h))
        _run(["--default-background-color=00000000", "--force-device-scale-factor=1",
              f"--window-size={w},{h}", f"--screenshot={out}", "file:///" + page.replace("\\", "/")], out)
    return out


def render_pdf(svg_text, out, w_pt, h_pt):
    """Vector PDF with the page sized to the artwork (sizes in points; 1 pt = 1/72 in)."""
    out = os.path.abspath(out)
    os.makedirs(os.path.dirname(out), exist_ok=True)
    if os.path.exists(out):
        os.remove(out)
    # CSS px are 1/96 in; size the page in pt so 1 SVG unit = 1 pt.
    w_px, h_px = w_pt * 96 / 72, h_pt * 96 / 72
    css = f"@page{{size:{w_pt}pt {h_pt}pt;margin:0}}"
    with tempfile.TemporaryDirectory() as tmp:
        page = os.path.join(tmp, "page.html")
        with open(page, "w", encoding="utf-8") as fh:
            fh.write(_page(svg_text, w_px, h_px, css))
        _run(["--no-pdf-header-footer", f"--print-to-pdf={out}",
              "file:///" + page.replace("\\", "/")], out)
    return out


def render_many(jobs, workers=6):
    """jobs: list of (svg_text, out, w, h). Renders in parallel; returns the paths."""
    with ThreadPoolExecutor(max_workers=workers) as pool:
        return list(pool.map(lambda j: render_png(*j), jobs))
