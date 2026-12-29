#!/usr/bin/env python3
"""Summarize Oyna viewer startup logs without printing unrelated log content."""

import argparse
import collections
import fileinput
import math
import re
import statistics
import sys

# Only accept known platform and timing fields. Logs can include private data.
RECORD = re.compile(
    r"\boyna_startup platform=(macos|ios|android|windows) "
    r"origin=(card|link|connect|activity|fixture_h264|fixture_hevc) "
    r"endpoint=(metal|layer|simulator|surface|texture|dxgi) "
    + " ".join(stage + r"_us=([0-9]{1,15})" for stage in ("open", "stream", "video", "decoded", "first"))
    + r"\b"
)
COLUMNS = ("setup", "negotiate", "video", "decode", "present", "total")


def collect(lines, origin=None):
    groups = collections.defaultdict(list)
    rejected = 0
    for line in lines:
        if "oyna_startup " not in line:
            continue
        match = RECORD.search(line)
        if not match:
            rejected += 1
            continue
        if origin and match[2] != origin:
            continue
        times = [0, *map(int, match.groups()[3:])]
        if times != sorted(times):
            rejected += 1
            continue
        durations = [b - a for a, b in zip(times, times[1:])]
        groups[match.groups()[:3]].append([*durations, times[-1]])
    return groups, rejected


def percentile95(values):
    return sorted(values)[math.ceil(0.95 * len(values)) - 1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="*", help="Text logs to pool, or stdin if omitted")
    parser.add_argument("--origin", choices=("card", "link", "connect", "activity"),
                        help="Only include this viewer action")
    parser.add_argument("--expected-attempts", type=int,
                        help="Fail if the total complete sample count differs from the number of attempts")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args()
    if args.expected_attempts is not None and args.expected_attempts < 1:
        parser.error("--expected-attempts must be positive")
    if args.selftest:
        line = ("prefix oyna_startup platform=ios origin=card endpoint=metal "
                "open_us=300 stream_us=2000 video_us=3000 decoded_us=4010 first_us=9900")
        groups, rejected = collect([line, line.replace("metal", "simulator"),
                                    line.replace("9900", "200"), "oyna_startup partial", "noise"])
        assert rejected == 2 and len(groups) == 2
        assert groups[("ios", "card", "metal")] == [[300, 1700, 1000, 1010, 5890, 9900]]
        mixed = [line, line.replace("card", "link"), line.replace("card", "connect")]
        for action in ("card", "link", "connect"):
            selected, rejected = collect(mixed, action)
            assert not rejected and list(selected) == [("ios", action, "metal")]
        assert percentile95(range(1, 21)) == 19
        print("Startup log checks passed")
        return 0
    with fileinput.input(args.logs, encoding="utf-8", errors="replace") as lines:
        groups, rejected = collect(lines, args.origin)
    if rejected:
        print(f"Ignored {rejected} incomplete or out-of-order startup records", file=sys.stderr)
    completed = sum(map(len, groups.values()))
    if args.expected_attempts:
        print(f"{completed} complete samples for {args.expected_attempts} expected attempts", file=sys.stderr)
    if not groups:
        print("No complete startup samples", file=sys.stderr)
        return 1
    print("platform origin endpoint n statistic " + " ".join(c + "_ms" for c in COLUMNS))
    for key, rows in sorted(groups.items()):
        for label, reducer in (("median", statistics.median), ("p95", percentile95)):
            print(*key, len(rows), label, *(f"{reducer(v) / 1000:.3f}" for v in zip(*rows)))
    return int(args.expected_attempts is not None and completed != args.expected_attempts)


if __name__ == "__main__":
    sys.exit(main())
