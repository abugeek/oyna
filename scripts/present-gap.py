#!/usr/bin/env python3
"""Find freezes and drop recovery in a series of presented frame timestamps.

This is the "no freeze longer than 200 ms, picture back within 300 ms of a
one-second drop" half of 07-M0. The viewer writes one line per presented frame;
the scripts/latency-flash.ps1 run supplies the flash marks for the camera path,
while this analyzer works purely from the viewer's own presentation clock, so it
needs no second machine and no camera.

Input is a CSV with a `pts_s` column (seconds) or a `present_ms` column
(milliseconds); the first column is used when a single unnamed column of numbers
is present, and seconds are assumed then. Rows that repeat a timestamp are one
presentation, not two: a frame drawn twice is a redraw, not a new picture.

A freeze is a gap longer than --freeze-ms between two distinct frames. A gap
that overlaps --drop-window was injected on purpose (clumsy or a cable pull) and
is reported separately as the drop gap instead of being counted as a freeze;
counting it would double-report one known event.

    python scripts/present-gap.py viewer-frames.csv --freeze-ms 200 \
        --drop-window 12.0,13.0 --out present-gap.csv

    python scripts/present-gap.py --selftest

Python 3.9+, standard library only.
"""

import argparse
import contextlib
import csv
import io
import sys
import tempfile
from pathlib import Path

DEFAULT_FREEZE_MS = 200.0
TIMESTAMP_COLUMNS = ("pts_s", "present_ms")
# Two timestamps closer than this are the same presentation; the viewer writes
# more decimals than the eye or the encoder can distinguish.
SAME_FRAME_S = 1e-6
CSV_HEADER = (
    "frames,distinct_frames,freezes,worst_gap_ms,longest_freeze_ms,"
    "drop_start_s,drop_end_s,drop_gap_ms,recovery_ms"
)


def parse_drop(value):
    parts = [part for part in value.split(",") if part.strip()]
    try:
        numbers = [float(part) for part in parts]
    except ValueError:
        raise argparse.ArgumentTypeError("drop window must be numbers: START[,END]")
    if len(numbers) == 1:
        return numbers[0], numbers[0] + 1.0
    if len(numbers) != 2:
        raise argparse.ArgumentTypeError("drop window must be START,END or START")
    start, end = numbers
    if end <= start:
        raise argparse.ArgumentTypeError("drop window END must be after START")
    return start, end


def read_timestamps(path, column=None):
    """Return presentation times in seconds, in file order."""
    with path.open(newline="", encoding="utf-8-sig") as handle:
        rows = [row for row in csv.reader(handle) if row and any(cell.strip() for cell in row)]
    if not rows:
        raise SystemExit("no rows in {}".format(path))

    def numeric(cell):
        try:
            float(cell)
        except (TypeError, ValueError):
            return False
        return True

    header = None
    if not numeric(rows[0][0].strip()):
        header = [cell.strip() for cell in rows[0]]
        rows = rows[1:]
    if not rows:
        raise SystemExit("no timestamps in {}".format(path))

    if column is not None:
        if header is None or column not in header:
            raise SystemExit("column {} is not in {}".format(column, path))
        index = header.index(column)
        scale = 1000.0 if header[index] == "present_ms" else 1.0
        label = header[index]
    elif header is not None:
        known = [name for name in TIMESTAMP_COLUMNS if name in header]
        if not known:
            raise SystemExit(
                "{} has no pts_s or present_ms column; pass --column".format(path)
            )
        label = known[0]
        index = header.index(label)
        scale = 1000.0 if label == "present_ms" else 1.0
    else:
        label = "column 1"
        index = 0
        scale = 1.0
        print("warning: no header in {}; assuming column 1 is seconds".format(path), file=sys.stderr)

    values = []
    for row in rows:
        if index >= len(row):
            continue
        cell = row[index].strip()
        if not cell:
            continue
        try:
            values.append(float(cell) / scale)
        except ValueError as error:
            raise SystemExit("{}: {!r} in {} is not a number".format(error, cell, path))
    if not values:
        raise SystemExit("no numeric timestamps in {} ({})".format(path, label))
    return values


def distinct(times):
    """Collapse repeated presentations and keep the series monotonic."""
    result = []
    for value in times:
        if result and abs(value - result[-1]) <= SAME_FRAME_S:
            continue
        result.append(value)
    return result


def overlaps(start, end, window):
    if window is None:
        return False
    return end > window[0] and start < window[1]


def analyze(times, freeze_ms, drop=None):
    """Return the gap summary. `times` must be presentation times in seconds."""
    ordered = distinct(times)
    gaps = []
    for index in range(1, len(ordered)):
        start = ordered[index - 1]
        end = ordered[index]
        gaps.append({"start": start, "end": end, "ms": (end - start) * 1000.0})

    freezes = [gap for gap in gaps if gap["ms"] > freeze_ms and not overlaps(gap["start"], gap["end"], drop)]
    dropped = [gap for gap in gaps if overlaps(gap["start"], gap["end"], drop)]

    recovery_ms = None
    if drop is not None:
        after = [value for value in ordered if value > drop[1]]
        if after:
            recovery_ms = (after[0] - drop[1]) * 1000.0

    return {
        "frames": len(times),
        "distinct_frames": len(ordered),
        "freezes": len(freezes),
        "worst_gap_ms": max((gap["ms"] for gap in gaps), default=0.0),
        "longest_freeze_ms": max((gap["ms"] for gap in freezes), default=0.0),
        "drop_start_s": drop[0] if drop else None,
        "drop_end_s": drop[1] if drop else None,
        "drop_gap_ms": max((gap["ms"] for gap in dropped), default=0.0) if drop else None,
        "recovery_ms": recovery_ms,
    }


def format_number(value):
    return "" if value is None else "{:.3f}".format(value)


def write_csv(path, result):
    line = ",".join(
        str(result[key]) if isinstance(result[key], int) else format_number(result[key])
        for key in CSV_HEADER.split(",")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(CSV_HEADER + "\n" + line + "\n", encoding="utf-8")


def report(result):
    print("frames={}".format(result["frames"]))
    print("distinct_frames={}".format(result["distinct_frames"]))
    print("freezes={}".format(result["freezes"]))
    print("worst_gap_ms={:.3f}".format(result["worst_gap_ms"]))
    print("longest_freeze_ms={:.3f}".format(result["longest_freeze_ms"]))
    if result["drop_start_s"] is not None:
        print("drop_window_s={:.3f},{:.3f}".format(result["drop_start_s"], result["drop_end_s"]))
        print("drop_gap_ms={:.3f}".format(result["drop_gap_ms"]))
        print("recovery_ms={}".format(format_number(result["recovery_ms"])))


def synthetic_series(hz=60.0, seconds=5.0, skip=(), duplicates=()):
    """Steady `hz` frames per second with selected windows removed."""
    times = []
    steps = int(round(seconds * hz))
    for index in range(steps):
        value = index / hz
        if any(start <= value < end for start, end in skip):
            continue
        times.append(value)
        if value in duplicates:
            times.append(value)
    return times


def run_selftest(args):
    failures = []

    def check(name, condition, detail):
        status = "ok  " if condition else "FAIL"
        print("{} {:<14} {}".format(status, name, detail))
        if not condition:
            failures.append(name)

    freeze_window = (1.0, 1.25)
    drop_window = (3.0, 4.0)

    steady = synthetic_series()
    steady_result = analyze(steady, DEFAULT_FREEZE_MS)
    check(
        "steady",
        steady_result["freezes"] == 0 and abs(steady_result["worst_gap_ms"] - 1000.0 / 60.0) < 1e-6,
        "freezes=0 worst_gap_ms={:.3f}".format(steady_result["worst_gap_ms"]),
    )

    with_events = synthetic_series(skip=(freeze_window, drop_window))
    result = analyze(with_events, DEFAULT_FREEZE_MS, drop_window)
    check("freezes", result["freezes"] == 1, "freezes={} (250 ms freeze only)".format(result["freezes"]))
    check(
        "longest-freeze",
        240.0 <= result["longest_freeze_ms"] <= 300.0,
        "longest_freeze_ms={:.3f} (expect ~267)".format(result["longest_freeze_ms"]),
    )
    check(
        "worst-gap",
        1000.0 <= result["worst_gap_ms"] <= 1020.0,
        "worst_gap_ms={:.3f} (expect 1000 + one frame interval)".format(result["worst_gap_ms"]),
    )
    check(
        "drop-gap",
        1000.0 <= result["drop_gap_ms"] <= 1020.0,
        "drop_gap_ms={:.3f}".format(result["drop_gap_ms"]),
    )
    check(
        "recovery",
        result["recovery_ms"] is not None and 0.0 <= result["recovery_ms"] <= 20.0,
        "recovery_ms={:.3f} (expect <= 20)".format(result["recovery_ms"] or 0.0),
    )

    counted = analyze(with_events, DEFAULT_FREEZE_MS)
    check(
        "drop-counted",
        counted["freezes"] == 2,
        "freezes={} without --drop-window (the drop is a freeze too)".format(counted["freezes"]),
    )

    # A frame presented twice is one picture; it must not create a zero gap or
    # inflate the frame count used to spot freezes.
    doubled = synthetic_series(duplicates=(0.5, 2.0))
    doubled_result = analyze(doubled, DEFAULT_FREEZE_MS)
    check(
        "duplicates",
        doubled_result["distinct_frames"] == len(steady),
        "distinct_frames={} of {} rows".format(doubled_result["distinct_frames"], doubled_result["frames"]),
    )

    with tempfile.TemporaryDirectory(prefix="oyna-present-gap-") as directory:
        root = Path(directory)
        for label, header, scale in (
            ("pts_s", "pts_s", 1.0),
            ("present_ms", "present_ms", 1000.0),
        ):
            path = root / "{}.csv".format(label)
            with path.open("w", newline="", encoding="utf-8") as handle:
                writer = csv.writer(handle)
                writer.writerow([header])
                for value in with_events:
                    writer.writerow(["{:.6f}".format(value * scale)])
            loaded = read_timestamps(path)
            parsed = analyze(loaded, DEFAULT_FREEZE_MS, drop_window)
            check(
                "read-" + label,
                len(loaded) == len(with_events)
                and abs(parsed["longest_freeze_ms"] - result["longest_freeze_ms"]) < 0.01,
                "{} rows, longest_freeze_ms={:.3f}".format(len(loaded), parsed["longest_freeze_ms"]),
            )

        out = root / "present-gap.csv"
        write_csv(out, result)
        text = out.read_text(encoding="utf-8")
        check("csv-header", text.splitlines()[0] == CSV_HEADER, CSV_HEADER)
        check("csv-row", len(text.splitlines()) == 2, "1 data row")
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            report(result)
        check(
            "report",
            "freezes=1" in buffer.getvalue() and "recovery_ms=" in buffer.getvalue(),
            "freezes=1 and recovery_ms reported",
        )

    if failures:
        print("selftest FAILED: {}".format(", ".join(failures)), file=sys.stderr)
        return 1
    print("selftest OK")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description="Presented-frame freeze and drop recovery analyser.")
    parser.add_argument("timestamps", nargs="?", type=Path, help="CSV of presented frame timestamps")
    parser.add_argument("--freeze-ms", type=float, default=DEFAULT_FREEZE_MS, help="gap that counts as a freeze")
    parser.add_argument(
        "--drop-window",
        type=parse_drop,
        default=None,
        help="START,END seconds of a known full drop; a single START means one second",
    )
    parser.add_argument("--column", default=None, help="timestamp column name if the CSV is unusual")
    parser.add_argument("--out", type=Path, default=None, help="CSV output path")
    parser.add_argument("--selftest", action="store_true", help="run the synthetic series checks and exit")
    args = parser.parse_args(argv)

    if args.selftest:
        return run_selftest(args)
    if args.timestamps is None:
        parser.error("timestamps CSV is required (or pass --selftest)")
    if not args.timestamps.is_file():
        parser.error("timestamps CSV not found: {}".format(args.timestamps))

    result = analyze(read_timestamps(args.timestamps, args.column), args.freeze_ms, args.drop_window)
    report(result)
    if args.out is not None:
        write_csv(args.out, result)
        print("out={}".format(args.out))
    if result["freezes"] > 0:
        print(
            "note: {} freeze(s) over {:.0f} ms".format(result["freezes"], args.freeze_ms)
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
