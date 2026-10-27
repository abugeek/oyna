#!/usr/bin/env python3
"""Convert Android `OrchardStats` logcat lines into a stream-policy trace.

Example:
  adb logcat -v time -s OrchardStats OrchardMobile > android.log
  python scripts/android-policy-trace.py --input android.log \
    --output crates/stream-policy/traces/android-2.4ghz-loss.json \
    --name "Honor TFY-LX1 · 2.4 GHz channel 11 · concurrent download"

The Android client feeds the policy presentation cadence, drops, queue depth,
and RTT. MediaCodec is pipelined, so its decode percentiles are intentionally
zero in the trace; `dlat` is a latency observation, not a throughput budget.
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from datetime import datetime
from pathlib import Path

LINE = re.compile(
    r"^(?P<date>\d{2}-\d{2}) (?P<time>\d{2}:\d{2}:\d{2}\.\d{3}) .*OrchardStats.*?: (?P<body>.*)$"
)
FIELD = re.compile(r"(\w+)=([^\s]+)")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser()
    parser.add_argument("--input", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--name", default="Android 2.4 GHz trace")
    parser.add_argument(
        "--intent", default="balanced", choices=["saver", "balanced", "quality", "latency"]
    )
    parser.add_argument("--display-hz", type=int, default=60)
    parser.add_argument("--max-width", type=int, default=1920)
    parser.add_argument("--max-height", type=int, default=1080)
    parser.add_argument("--max-fps", type=int, default=60)
    return parser.parse_args()


def timestamp_ms(date: str, clock: str, first: datetime | None) -> tuple[int, datetime]:
    # Logcat omits the year. The trace only needs relative time; use a fixed
    # non-leap year so cross-midnight sessions still produce positive deltas.
    parsed = datetime.strptime(f"2026-{date} {clock}", "%Y-%m-%d %H:%M:%S.%f")
    if first is None:
        first = parsed
    return int((parsed - first).total_seconds() * 1000), first


def main() -> int:
    args = parse_args()
    samples: list[dict[str, int | str | bool]] = []
    first: datetime | None = None
    previous_ms = -1

    with args.input.open(encoding="utf-8", errors="replace") as handle:
        for line in handle:
            match = LINE.search(line)
            if not match:
                continue
            values = dict(FIELD.findall(match.group("body")))
            try:
                arrived = int(values["arr"])
                presented = int(values["pres"])
                dropped = sum(int(part) for part in values["drop"].split("/"))
                queue = int(values["dq"])
                rtt = int(values["rrtt"])
                gap_values = [int(float(part)) for part in values["gap"].split("/") if part != "-"]
                # The client passes report.maxGapMs to the policy.
                gap = gap_values[-1] if gap_values else 0
            except (KeyError, ValueError):
                continue
            now_ms, first = timestamp_ms(match.group("date"), match.group("time"), first)
            # The client evaluates once per second; duplicate log lines within
            # the same second are not separate samples.
            if now_ms <= previous_ms:
                continue
            previous_ms = now_ms
            samples.append(
                {
                    # The policy ignores updates inside the first sample interval;
                    # start the clock at one second so the first sample is used.
                    "now_ms": now_ms + 1_000,
                    "decode_p50_ms": 0,
                    "decode_p95_ms": 0,
                    "arrived_fps": arrived,
                    "presented_fps": presented,
                    "dropped_frames": dropped,
                    "late_frames": 0,
                    "decode_queue": queue,
                    "rtt_ms": rtt,
                    "loss_ppm": 0,
                    "nack_ppm": 0,
                    "arrival_gap_p95_ms": gap,
                    "thermal": "nominal",
                    "low_power": False,
                }
            )

    if len(samples) < 10:
        print(f"only {len(samples)} samples found; expected at least 10", file=sys.stderr)
        return 1

    trace = {
        "scenarios": [
            {
                "name": args.name,
                "capabilities": {
                    "display_hz": args.display_hz,
                    "h264": {
                        "hardware": True,
                        "max_width": args.max_width,
                        "max_height": args.max_height,
                        "max_fps": args.max_fps,
                    },
                },
                "intent": args.intent,
                "samples": samples,
            }
        ]
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(trace, indent=2) + "\n", encoding="utf-8")
    print(f"wrote {len(samples)} samples to {args.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
