#!/usr/bin/env python3
"""Measure text sharpness from a host frame and the frames the viewer presented.

This is the "sharp within 0.5 s" half of 07-M0. The workflow:

1. Open scripts/text-sharpness/workload.html on the host at device pixel ratio
   1 and run it; it scrolls text, stops, and stamps the stop time plus a run id
   in the corner.
2. Capture the host frame at the stop (the Swift host's --dump-frame-on-idle,
   run with --dump-frame-on-idle so the last captured frame is written when the
   stream goes idle). That image is the reference: it is what the viewer should
   end up showing.
3. Save the viewer's presented frames around the stop. Every frame file name
   should carry its presentation time as `pts=<seconds>` or `<number>ms`
   (`frame-pts=1234.567.png`, `frame-000123ms.png`). The Tauri debug path writes
   BMP; BMP, PNG and JPEG all read through Pillow.
4. Run this script with the crop rectangle the page reported
   (window.__oyna.crop, also in the oyna-stop event).

SSIM is computed on luma only: chroma in this workload is identically zero, and
a luma comparison is what "the text is sharp" means. Gaussian window, 11x11,
sigma 1.5, C1 = 0.01^2, C2 = 0.03^2, data range 255. A value of 0.98 is the
agreed definition of sharp (see docs/plans/phase-1/07-sharp-text-and-intra-refresh.md).

    python scripts/text-sharpness/ssim.py \
        --source host-stop.png --presented viewer-frames \
        --crop 320,160,760,440 --stop-pts 12.345 --out sharpness.csv

    python scripts/text-sharpness/ssim.py --selftest

Python 3.9+, numpy and Pillow. No ffmpeg: fixtures and inputs are decoded by
Pillow so the self-test has no external dependency.
"""

import argparse
import contextlib
import io
import re
import sys
import tempfile
from pathlib import Path

try:
    import numpy as np
    from PIL import Image, ImageFilter
except ImportError as error:  # pragma: no cover - dependency message
    raise SystemExit("install numpy and Pillow: python -m pip install numpy pillow") from error


DEFAULT_THRESHOLD = 0.98
DEFAULT_HOLD_FRAMES = 3
CSV_HEADER = "run,frame,pts_s,ssim,time_to_sharp_ms,sharp_held"
IMAGE_SUFFIXES = {".png", ".jpg", ".jpeg", ".bmp"}

# `pts=12.345` is seconds, `pts=12345ms` is milliseconds; a bare `1234ms` in the
# name is accepted too so a viewer that only knows its frame counter can write
# `frame-1234ms.png`.
PTS_WITH_UNIT = re.compile(r"pts=([0-9]+(?:\.[0-9]+)?)(ms|s)?", re.IGNORECASE)
PTS_MILLIS = re.compile(r"([0-9]+(?:\.[0-9]+)?)ms", re.IGNORECASE)


def parse_pts(name):
    """Return the frame's presentation time in seconds, or None."""
    match = PTS_WITH_UNIT.search(name)
    if match:
        value = float(match.group(1))
        unit = (match.group(2) or "s").lower()
        return value / 1000.0 if unit == "ms" else value
    match = PTS_MILLIS.search(name)
    if match:
        return float(match.group(1)) / 1000.0
    return None


def parse_crop(value):
    parts = [int(part) for part in value.split(",")]
    if len(parts) != 4 or min(parts[2:]) <= 0 or min(parts[:2]) < 0:
        raise argparse.ArgumentTypeError("crop must be x,y,width,height")
    return parts[0], parts[1], parts[2], parts[3]


def gaussian_kernel(size=11, sigma=1.5):
    half = size // 2
    offsets = np.arange(size, dtype=np.float64) - half
    kernel = np.exp(-(offsets * offsets) / (2.0 * sigma * sigma))
    return kernel / kernel.sum()


def blur(image, kernel):
    """Separable gaussian with edge padding, keeping the input shape."""

    def apply(values, axis):
        radius = kernel.size // 2
        pad = [(0, 0), (0, 0)]
        pad[axis] = (radius, radius)
        padded = np.pad(values, pad, mode="edge")
        windows = np.lib.stride_tricks.sliding_window_view(padded, kernel.size, axis=axis)
        return np.tensordot(windows, kernel, axes=([-1], [0]))

    return apply(apply(image, 1), 0)


def ssim(source, presented):
    """Mean SSIM of two float luma images of equal shape."""
    if source.shape != presented.shape:
        raise ValueError(
            "crop size mismatch: source {}x{} vs presented {}x{}".format(
                source.shape[1], source.shape[0], presented.shape[1], presented.shape[0]
            )
        )
    smallest = min(source.shape)
    size = min(11, smallest if smallest % 2 == 1 else smallest - 1)
    if size < 3:
        raise ValueError("crop is too small for SSIM: {}".format(source.shape))
    kernel = gaussian_kernel(size)
    c1 = (0.01 * 255.0) ** 2
    c2 = (0.03 * 255.0) ** 2
    mu_source = blur(source, kernel)
    mu_presented = blur(presented, kernel)
    var_source = blur(source * source, kernel) - mu_source * mu_source
    var_presented = blur(presented * presented, kernel) - mu_presented * mu_presented
    covariance = blur(source * presented, kernel) - mu_source * mu_presented
    numerator = (2.0 * mu_source * mu_presented + c1) * (2.0 * covariance + c2)
    denominator = (mu_source ** 2 + mu_presented ** 2 + c1) * (var_source + var_presented + c2)
    return float(np.mean(numerator / denominator))


def load_luma(path, crop):
    """Load an image crop as float luma. Pillow converts to ITU-R 601 luma."""
    with Image.open(str(path)) as handle:
        image = handle.convert("L")
        x, y, width, height = crop
        if width <= 0 or height <= 0:
            raise ValueError("empty crop")
        if x + width > image.width or y + height > image.height:
            raise ValueError(
                "crop {}x{}+{}+{} is outside {} ({}x{})".format(
                    width, height, x, y, path.name, image.width, image.height
                )
            )
        return np.asarray(image.crop((x, y, x + width, y + height)), dtype=np.float64)


def collect_frames(directory, crop):
    """Return [(path, pts_seconds)] in presentation order.

    The PTS in the file name wins; if the names carry no PTS the modification
    time is used and treated as seconds since the first frame. Mixing the two
    would order frames by two different clocks, so it is refused with a warning.
    """
    paths = sorted(
        (path for path in directory.iterdir() if path.suffix.lower() in IMAGE_SUFFIXES),
        key=lambda path: path.name,
    )
    if not paths:
        raise SystemExit("no PNG/JPEG/BMP frames in {}".format(directory))
    stamps = [parse_pts(path.name) for path in paths]
    if all(stamp is not None for stamp in stamps):
        frames = list(zip(paths, stamps))
        frames.sort(key=lambda item: (item[1], item[0].name))
        return frames
    if any(stamp is not None for stamp in stamps):
        print(
            "warning: {} of {} frames have no PTS in the name; using mtime order".format(
                sum(1 for stamp in stamps if stamp is None), len(paths)
            ),
            file=sys.stderr,
        )
    mtimes = [path.stat().st_mtime for path in paths]
    order = sorted(range(len(paths)), key=lambda index: (mtimes[index], paths[index].name))
    base = mtimes[order[0]]
    return [(paths[index], mtimes[index] - base) for index in order]


def stop_seconds(args):
    """The reference instant every presented frame is timed against."""
    if args.stop_pts is not None:
        return args.stop_pts, "--stop-pts"
    from_source = parse_pts(args.source.name)
    if from_source is not None:
        return from_source, "source file name"
    return None, "none"


def analyze(args):
    crop = args.crop
    source = load_luma(args.source, crop)
    frames = collect_frames(args.presented, crop)
    stop, stop_origin = stop_seconds(args)
    if stop is None:
        stop = frames[0][1]
        stop_origin = "first presented frame (pass --stop-pts for a real number)"
        print("warning: no stop time found; " + stop_origin, file=sys.stderr)

    rows = []
    for path, pts in frames:
        presented = load_luma(path, crop)
        score = ssim(source, presented)
        rows.append({"frame": path.name, "pts": pts, "ssim": score})

    threshold = args.threshold
    hold = max(1, args.hold)
    sharp = [row["ssim"] >= threshold for row in rows]
    for index, row in enumerate(rows):
        row["held"] = bool(sharp[index : index + hold]) and len(sharp[index : index + hold]) == hold
        row["time_ms"] = (row["pts"] - stop) * 1000.0

    first_sharp = None
    for index, row in enumerate(rows):
        if row["pts"] >= stop and sharp[index]:
            first_sharp = index
            break
    held_three = bool(first_sharp is not None and rows[first_sharp]["held"])

    lines = [CSV_HEADER]
    for row in rows:
        after_stop = row["time_ms"] >= -1e-6
        lines.append(
            "{},{},{:.6f},{:.6f},{},{}".format(
                args.run,
                row["frame"],
                row["pts"],
                row["ssim"],
                "{:.1f}".format(row["time_ms"]) if after_stop else "",
                "true" if row["held"] else "false",
            )
        )
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text("\n".join(lines) + "\n", encoding="utf-8")

    print("run={}".format(args.run))
    print("stop_pts_s={:.6f} ({})".format(stop, stop_origin))
    print("threshold={:.4f} hold_frames={}".format(threshold, hold))
    print("frames={} crop={},{},{},{}".format(len(rows), crop[0], crop[1], crop[2], crop[3]))
    print("max_ssim={:.6f}".format(max(row["ssim"] for row in rows)))
    if first_sharp is None:
        print("first_sharp=none")
        print("time_to_sharp_ms=")
        print("sharp_held=false")
        return 1
    row = rows[first_sharp]
    print("first_sharp_pts_s={:.6f}".format(row["pts"]))
    print("time_to_sharp_ms={:.1f}".format(row["time_ms"]))
    print("sharp_held={}".format("true" if held_three else "false"))
    print("out={}".format(args.out))
    return 0


def fixture_image(width=320, height=200):
    """Black-on-white strokes on a fixed seed: text-like high frequency content."""
    generator = np.random.default_rng(20261031)
    values = np.full((height, width), 255, dtype=np.uint8)
    for row in range(8, height - 8, 16):
        column = 8
        while column < width - 12:
            run = int(generator.integers(1, 5)) if column % 7 else 2
            thickness = int(generator.integers(1, 3))
            if generator.random() < 0.75:
                values[row : row + 8, column : column + run] = 0
            if thickness == 2:
                values[row + 9 : row + 10, column : column + run] = 0
            column += run + 2
    return Image.fromarray(values, mode="L")


def run_selftest(args):
    """Assert the SSIM ordering the sharpness target depends on."""
    failures = []

    def check(name, condition, detail):
        status = "ok  " if condition else "FAIL"
        print("{} {:<10} {}".format(status, name, detail))
        if not condition:
            failures.append(name)

    with tempfile.TemporaryDirectory(prefix="oyna-ssim-selftest-") as directory:
        root = Path(directory)
        base = fixture_image()
        base_path = root / "base.png"
        base.save(str(base_path))

        identical_path = root / "identical.png"
        base.save(str(identical_path))
        jpeg_path = root / "jpeg.jpg"
        base.save(str(jpeg_path), quality=92)
        blurred_path = root / "blurred.png"
        base.filter(ImageFilter.GaussianBlur(1.2)).save(str(blurred_path))
        shifted = Image.new("L", base.size, 255)
        shifted.paste(base, (3, 2))
        shifted_path = root / "shifted.png"
        shifted.save(str(shifted_path))
        generator = np.random.default_rng(7)
        base_values = np.asarray(base, dtype=np.float64)
        noisy = base_values + generator.normal(0.0, 12.0, base_values.shape)
        noisy_path = root / "noisy.png"
        Image.fromarray(np.clip(noisy, 0, 255).astype(np.uint8), mode="L").save(str(noisy_path))

        crop = (0, 0, base.width, base.height)
        reference = load_luma(base_path, crop)
        scores = {}
        for name, path in (
            ("identical", identical_path),
            ("jpeg", jpeg_path),
            ("blur", blurred_path),
            ("shift", shifted_path),
            ("noise", noisy_path),
        ):
            scores[name] = ssim(reference, load_luma(path, crop))

        check("identical", scores["identical"] > 0.999, "ssim={:.6f} (expect ~1.0)".format(scores["identical"]))
        check("jpeg", scores["jpeg"] > 0.98, "ssim={:.6f} (expect > 0.98)".format(scores["jpeg"]))
        check("blur", scores["blur"] < 0.98, "ssim={:.6f} (expect < 0.98)".format(scores["blur"]))
        check("shift", scores["shift"] < 0.98, "ssim={:.6f} (expect < 0.98)".format(scores["shift"]))
        check("noise", scores["noise"] < 0.98, "ssim={:.6f} (expect < 0.98)".format(scores["noise"]))
        check(
            "ordering",
            scores["identical"] > scores["jpeg"] > max(scores["blur"], scores["shift"], scores["noise"]),
            "identical > jpeg > each degraded copy",
        )

        # Filename PTS is the only ordering input for real runs, so both
        # conventions are checked here instead of being discovered on the rig.
        check(
            "pts-seconds",
            abs(parse_pts("frame-pts=12.345.png") - 12.345) < 1e-9,
            "frame-pts=12.345.png -> 12.345 s",
        )
        check(
            "pts-millis",
            abs(parse_pts("frame-00012345ms.png") - 12.345) < 1e-9,
            "frame-00012345ms.png -> 12.345 s",
        )
        check(
            "pts-explicit-ms",
            abs(parse_pts("frame-pts=12345ms.png") - 12.345) < 1e-9,
            "frame-pts=12345ms.png -> 12.345 s",
        )
        check("pts-none", parse_pts("frame-0007.png") is None, "frame-0007.png -> None")

        # End-to-end: a directory of frames and a stop time, as on the rig.
        frames_dir = root / "frames"
        frames_dir.mkdir()
        for index, pts in enumerate((9.900, 10.000, 10.016, 10.033, 10.050, 10.067)):
            image = base if index >= 2 else base.filter(ImageFilter.GaussianBlur(1.2))
            image.save(str(frames_dir / "frame-pts={:.3f}.png".format(pts)))
        out = root / "sharpness.csv"
        args.source = base_path
        args.presented = frames_dir
        args.crop = crop
        args.stop_pts = 10.0
        args.out = out
        args.run = "selftest"
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            exit_code = analyze(args)
        summary = buffer.getvalue()
        text = out.read_text(encoding="utf-8")
        check("analyze-exit", exit_code == 0, "exit={}".format(exit_code))
        check("csv-header", text.splitlines()[0] == CSV_HEADER, CSV_HEADER)
        check("csv-rows", len(text.splitlines()) == 7, "{} rows".format(len(text.splitlines()) - 1))
        sharp_line = [line for line in text.splitlines() if line.endswith(",true")]
        check("csv-held", bool(sharp_line), "a frame is marked held for 3")
        check(
            "summary",
            "time_to_sharp_ms=16.0" in summary and "sharp_held=true" in summary,
            "time_to_sharp_ms=16.0 sharp_held=true",
        )

    if failures:
        print("selftest FAILED: {}".format(", ".join(failures)), file=sys.stderr)
        return 1
    print("selftest OK")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="Text sharpness (SSIM) for the 07-M0 harness.")
    parser.add_argument("--selftest", action="store_true", help="run the fixture checks and exit")
    parser.add_argument("--source", type=Path, help="host frame at the stop (reference image)")
    parser.add_argument("--presented", type=Path, help="directory of viewer frames")
    parser.add_argument("--crop", type=parse_crop, help="x,y,width,height in frame pixels")
    parser.add_argument("--out", type=Path, help="CSV output path")
    parser.add_argument(
        "--stop-pts",
        type=float,
        default=None,
        help="stop time in the presented clock, seconds; defaults to the source file name",
    )
    parser.add_argument("--run", default="", help="run id written into the CSV")
    parser.add_argument("--threshold", type=float, default=DEFAULT_THRESHOLD, help="sharp SSIM threshold")
    parser.add_argument("--hold", type=int, default=DEFAULT_HOLD_FRAMES, help="frames that must stay sharp")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest(args)

    missing = [
        name
        for name, value in (
            ("--source", args.source),
            ("--presented", args.presented),
            ("--crop", args.crop),
            ("--out", args.out),
        )
        if value is None
    ]
    if missing:
        parser.error("missing " + ", ".join(missing))
    if not args.source.is_file():
        parser.error("source image not found: {}".format(args.source))
    if not args.presented.is_dir():
        parser.error("presented frames directory not found: {}".format(args.presented))
    if not args.run:
        args.run = args.source.stem
    return analyze(args)


if __name__ == "__main__":
    raise SystemExit(main())
