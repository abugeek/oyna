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
NEGOTIATION = re.compile(
    r"\boyna_negotiation platform=(android|ios) (?:claim_us=([0-9]{1,15}) )?"
    r"auth_us=([0-9]{1,15}) hello_us=([0-9]{1,15})(?: ack_us=([0-9]{1,15}))?(?=\s*$)"
)


def collect_negotiation(lines):
    """One condition per log. Never pair unrelated startup and negotiation lines."""
    groups = collections.defaultdict(list)
    rejected = 0
    for line in lines:
        if "oyna_negotiation " not in line:
            continue
        match = NEGOTIATION.search(line)
        if not match:
            rejected += 1
            continue
        platform, claim, auth, hello, ack = match.groups()
        android = platform == "android"
        if (claim is not None) != android or (ack is not None) != android:
            rejected += 1
            continue
        auth, hello = int(auth), int(hello)
        if auth > hello or (android and (int(claim) > auth or int(ack) < hello)):
            rejected += 1
            continue
        # The dial already runs during activity creation. Claim is an
        # overlapping milestone, so do not add it to auth_ready.
        groups[platform].append([int(claim) if android else None, auth, hello - auth,
                                 int(ack) - hello if android else None])
    return groups, rejected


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


def check_budget(groups, expected, budget_ms):
    """Count every attempt and check the unrounded p95 against a strict limit."""
    if len(groups) != 1:
        return False, "Use one platform, origin and endpoint per budget check"
    rows = next(iter(groups.values()))
    times = [row[-1] for row in rows]
    limit_us = budget_ms * 1000
    fast = sum(value < limit_us for value in times)
    passed = len(times) == expected and percentile95(times) < limit_us
    result = "PASS" if passed else "FAIL"
    return passed, f"{result} {fast}/{expected} attempts below {budget_ms} ms"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", nargs="*", help="Text logs to pool, or stdin if omitted")
    parser.add_argument("--origin", choices=("card", "link", "connect", "activity"),
                        help="Only include this viewer action")
    parser.add_argument("--expected-attempts", type=int,
                        help="Fail if the total complete sample count differs from the number of attempts")
    parser.add_argument("--budget-ms", type=int,
                        help="Require complete results and p95 strictly below this many milliseconds")
    parser.add_argument("--negotiation", action="store_true",
                        help="Summarize mobile negotiation milestones separately from presentation")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args()
    if args.expected_attempts is not None and args.expected_attempts < 1:
        parser.error("--expected-attempts must be positive")
    if args.negotiation and (args.origin or args.budget_ms is not None):
        parser.error("--origin and --budget-ms require presentation records")
    if args.budget_ms is not None and (args.budget_ms <= 0 or not args.expected_attempts or not args.origin):
        parser.error("--budget-ms requires a positive limit, --origin and --expected-attempts")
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
        series = {"one": [[299999]] * 19 + [[300001]]}
        assert check_budget(series, 20, 300)[0]
        assert not check_budget(series, 21, 300)[0]
        assert not check_budget({**series, "other": [[1]]}, 21, 300)[0]
        series["one"][0] = [300000]
        assert not check_budget(series, 20, 300)[0]
        android = "oyna_negotiation platform=android claim_us=300 auth_us=400 hello_us=415 ack_us=640"
        ios = "oyna_negotiation platform=ios auth_us=700 hello_us=721"
        groups, rejected = collect_negotiation([
            "log: " + android, ios, android.replace("640", "410"), android.replace("300", "401"),
            ios.replace("721", "699"), android.split(" ack_us")[0], ios + " ack_us=780", line,
        ])
        assert rejected == 5
        assert groups == {"android": [[300, 400, 15, 225]], "ios": [[None, 700, 21, None]]}
        print("Startup log checks passed")
        return 0
    with fileinput.input(args.logs, encoding="utf-8", errors="replace") as lines:
        groups, rejected = collect_negotiation(lines) if args.negotiation else collect(lines, args.origin)
    if rejected:
        print(f"Ignored {rejected} incomplete or out-of-order startup records", file=sys.stderr)
    completed = sum(map(len, groups.values()))
    if args.expected_attempts:
        print(f"{completed} complete samples for {args.expected_attempts} expected attempts", file=sys.stderr)
    if not groups:
        print("No complete startup samples", file=sys.stderr)
        return 1
    if args.budget_ms:
        if rejected:
            print("Cannot verify budget with malformed records", file=sys.stderr)
            return 1
        passed, message = check_budget(groups, args.expected_attempts, args.budget_ms)
        print(message, file=sys.stderr)
    else:
        passed = args.expected_attempts is None or completed == args.expected_attempts
    if args.negotiation:
        print("platform n statistic claim_ms auth_ready_ms hello_after_auth_ms ack_after_hello_ms")
    else:
        print("platform origin endpoint n statistic " + " ".join(c + "_ms" for c in COLUMNS))
    for key, rows in sorted(groups.items()):
        fields = (key,) if args.negotiation else key
        for label, reducer in (("median", statistics.median), ("p95", percentile95)):
            print(*fields, len(rows), label,
                  *("-" if v[0] is None else f"{reducer(v) / 1000:.3f}" for v in zip(*rows)))
    return int(not passed or (args.negotiation and rejected > 0))


if __name__ == "__main__":
    sys.exit(main())
