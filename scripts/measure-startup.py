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


# A stage is always measured on one clock, in one line. In particular, a
# capture reconfiguration may emit setup without a new viewer opening.
STAGES = {
    "lookup": ("oyna_display_lookup", ("lead",), r" early=(true|false) standby=(true|false)"),
    "capture": ("oyna_capture_setup", ("content_wait", "filter_ready", "live"), r" fallback=(true|false)"),
    "keyframe": ("oyna_host_startup", ("capture_to_keyframe", "encode"),
                 r" bytes=[0-9]{1,15} paused=(true|false) codec=[0-9]{1,3}"),
    "prepare": ("oyna_vt_prepare", ("prepare",), r" standby=(true|false)"),
    "submit": ("oyna_vt_startup", ("submit",), ""),
    "callback": ("oyna_vt_output", ("callback", "assembly"), ""),
    "recovery": ("oyna_vt_recovery", ("elapsed",), ""),
    "activity": ("oyna_activity", ("launch", "content", "resume", "layout"), ""),
    "codec-open": ("oyna_codec_open", ("surface", "configure"),
                   r" adopted=(true|false) primed=(true|false)"),
    "codec-ready": ("oyna_codec_ready", ("dispatch", "acquire", "ready"), ""),
    "mediacodec": ("oyna_mediacodec", ("configure", "start", "other"), r" staged=(true|false)"),
    "decoder": ("oyna_decoder", ("create", "surface_wait", "arrival_to_feed"), ""),
    "dial": ("oyna_dial", ("dispatch", "tcp", "tls", "proof", "adopt"),
             r"(?: redial=(?:true|false))? path=(device|pinned|upgrade)"),
    "tcp": ("oyna_tcp", ("lookup", "connect", "backup_delay"),
            r" route=(direct|redial|original|backup|reuse) saved=(true|false)"),
}


def collect_stage(lines, stage):
    marker, columns, suffix = STAGES[stage]
    fields = " ".join(name + r"_us=([0-9]{1,15})" for name in columns)
    pattern = re.compile(r"\b" + marker + " " + fields + suffix + r"\s*$")
    groups = collections.defaultdict(list)
    rejected = 0
    for line in lines:
        if marker + " " not in line:
            continue
        match = pattern.search(line)
        if not match:
            rejected += 1
            continue
        values = list(map(int, match.groups()[:len(columns)]))
        if stage == "capture" and values[0] > values[1]:
            rejected += 1
            continue
        if stage == "codec-open":
            adopted, primed = match.groups()[-2:]
            groups[f"adopted={adopted} primed={primed}"].append(values)
            continue
        if stage == "tcp":
            route, saved = match.groups()[-2:]
            raced = route in ("original", "backup")
            if raced != (values[2] > 0) or values[2] > values[1] or (saved == "true" and not raced):
                rejected += 1
                continue
            groups[f"route={route} saved={saved}"].append(values)
            continue
        if stage == "lookup":
            early, standby = match.groups()[-2:]
            if standby == "true" and early != "true":
                rejected += 1
                continue
            groups[f"early={early} standby={standby}"].append(values)
            continue
        group = {"capture": "fallback", "keyframe": "paused", "prepare": "standby",
                 "dial": "path", "mediacodec": "staged"}.get(stage)
        android = stage in ("decoder", "activity", "codec-ready")
        key = f"{group}={match.groups()[-1]}" if group else ("android" if android else "macos")
        groups[key].append(values)
    return groups, rejected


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
    detail = parser.add_mutually_exclusive_group()
    detail.add_argument("--negotiation", action="store_true",
                        help="Summarize mobile negotiation milestones separately from presentation")
    detail.add_argument("--stage", choices=STAGES,
                        help="Report display lookup, capture, VideoToolbox, first keyframe, Android activity, dial or decoder timings")
    parser.add_argument("--selftest", action="store_true")
    args = parser.parse_args()
    if args.expected_attempts is not None and args.expected_attempts < 1:
        parser.error("--expected-attempts must be positive")
    diagnostic = args.negotiation or args.stage is not None
    if diagnostic and (args.origin or args.budget_ms is not None):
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
        lookup = "oyna_display_lookup lead_us=11200 early=true standby=false"
        assert collect_stage([lookup, lookup.replace("false", "true"), lookup + " extra",
                              lookup.replace("11200", "-1"),
                              lookup.replace("true standby=false", "false standby=true")], "lookup") == (
            {"early=true standby=false": [[11200]], "early=true standby=true": [[11200]]}, 3)
        setup = "oyna_capture_setup content_wait_us=15 filter_ready_us=25 live_us=60 fallback=false"
        groups, rejected = collect_stage([setup, setup.replace("false", "true"),
                                           setup.replace("25", "5"), "oyna_capture_setup partial"], "capture")
        assert rejected == 2 and groups == {"fallback=true": [[15, 25, 60]], "fallback=false": [[15, 25, 60]]}
        host = "oyna_host_startup capture_to_keyframe_us=90 encode_us=30 bytes=300 paused=false codec=1"
        assert collect_stage([host, setup], "keyframe") == ({"paused=false": [[90, 30]]}, 0)
        prepare = "oyna_vt_prepare prepare_us=12 standby=true"
        assert collect_stage([prepare, prepare.replace("true", "false"), prepare.replace("true", "unknown"),
                              host], "prepare") == ({"standby=true": [[12]], "standby=false": [[12]]}, 1)
        submit = "oyna_vt_startup submit_us=17"
        assert collect_stage([submit, submit + " extra", host], "submit") == ({"macos": [[17]]}, 1)
        output = "oyna_vt_output callback_us=43000 assembly_us=21"
        assert collect_stage([output, output + " extra", output.replace("21", "-1"),
                              output.split(" assembly")[0], submit], "callback") == ({"macos": [[43000, 21]]}, 3)
        recovery = "oyna_vt_recovery elapsed_us=88000"
        assert collect_stage([recovery, recovery + " extra", output], "recovery") == ({"macos": [[88000]]}, 1)
        codec = "oyna_mediacodec configure_us=12000 start_us=26000 other_us=1300 staged=true"
        assert collect_stage([codec, codec.replace("true", "false"), codec.replace("true", "0"),
                              codec.replace("12000", "-1"), codec + " extra"], "mediacodec") == (
            {"staged=true": [[12000, 26000, 1300]], "staged=false": [[12000, 26000, 1300]]}, 3)
        opening = "oyna_codec_open surface_us=80000 configure_us=30000 adopted=true primed=false"
        assert collect_stage([opening, opening.replace("false", "true"), opening + " extra",
                              opening.replace("80000", "-1"), opening.replace("true", "yes")], "codec-open") == (
            {"adopted=true primed=false": [[80000, 30000]], "adopted=true primed=true": [[80000, 30000]]}, 3)
        activity = "oyna_activity launch_us=12 content_us=80 resume_us=0 layout_us=32"
        assert collect_stage([activity, activity + " extra", activity.replace("12", "-1"),
                              activity.split(" layout")[0], opening], "activity") == ({"android": [[12, 80, 0, 32]]}, 3)
        decode = "oyna_decoder create_us=30 surface_wait_us=0 arrival_to_feed_us=3"
        assert collect_stage([decode, decode + " extra"], "decoder") == ({"android": [[30, 0, 3]]}, 1)
        ready = "oyna_codec_ready dispatch_us=120 acquire_us=45 ready_us=184000"
        assert collect_stage([ready, ready.replace("45", "-1"), ready + " extra",
                              ready.split(" ready_us")[0], opening], "codec-ready") == ({"android": [[120, 45, 184000]]}, 3)
        dial = "oyna_dial dispatch_us=1 tcp_us=223 tls_us=71 proof_us=19 adopt_us=3 path=pinned"
        groups, rejected = collect_stage([
            "log: " + dial, dial.replace("path=pinned", "redial=true path=upgrade"),
            dial.replace("path=pinned", "redial=false path=device"), dial.replace("path", "redial=x path"),
            dial.replace("pinned", "unknown"), dial + " extra", dial.replace("223", "-1"),
            dial.replace("223", "1" * 16), dial.replace("proof_us=19 ", ""), decode,
        ], "dial")
        assert rejected == 6
        assert groups == {f"path={path}": [[1, 223, 71, 19, 3]] for path in ("pinned", "upgrade", "device")}
        tcp = "oyna_tcp lookup_us=850 connect_us=33750 backup_delay_us=24000 route=backup saved=true"
        reuse = "oyna_tcp lookup_us=51 connect_us=1200 backup_delay_us=0 route=reuse saved=false"
        groups, rejected = collect_stage([
            tcp, reuse, dial, tcp.replace("24000", "0"), tcp.replace("24000", "34000"),
            tcp.replace("backup saved", "other saved"), reuse.replace("false", "true"),
            reuse.replace("51", "-1"), tcp + " extra",
        ], "tcp")
        assert rejected == 6
        assert groups == {"route=backup saved=true": [[850, 33750, 24000]],
                          "route=reuse saved=false": [[51, 1200, 0]]}
        print("Startup log checks passed")
        return 0
    with fileinput.input(args.logs, encoding="utf-8", errors="replace") as lines:
        if args.stage:
            groups, rejected = collect_stage(lines, args.stage)
        elif args.negotiation:
            groups, rejected = collect_negotiation(lines)
        else:
            groups, rejected = collect(lines, args.origin)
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
    if args.stage:
        print("group n statistic " + " ".join(name + "_ms" for name in STAGES[args.stage][1]))
    elif args.negotiation:
        print("platform n statistic claim_ms auth_ready_ms hello_after_auth_ms ack_after_hello_ms")
    else:
        print("platform origin endpoint n statistic " + " ".join(c + "_ms" for c in COLUMNS))
    for key, rows in sorted(groups.items()):
        fields = (key,) if diagnostic else key
        for label, reducer in (("median", statistics.median), ("p95", percentile95)):
            print(*fields, len(rows), label,
                  *("-" if v[0] is None else f"{reducer(v) / 1000:.3f}" for v in zip(*rows)))
    return int(not passed or (diagnostic and rejected > 0))


if __name__ == "__main__":
    sys.exit(main())
