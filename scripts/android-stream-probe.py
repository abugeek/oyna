#!/usr/bin/env python3
"""Real-device stream measurement for the Android client.

Runs on the machine the phone is attached to (adb on PATH). It:

1. estimates the phone-minus-host wall-clock offset over USB using a
   persistent `adb shell` and the minimum-RTT sample (error <= RTT/2);
2. clears logcat, optionally launches the activity, and records for
   `--seconds`;
3. summarizes `OrchardStats` (per-second pipeline telemetry) and, when the
   app runs with `--ez latencyProbe true` against scripts/latency-probe.html,
   `OrchardProbe` barcode reads as host-draw -> phone-surface latency.

The probe latency excludes host compositor/scanout before capture and phone
compositor/scanout after the TextureView latch, so true glass-to-glass is
higher by roughly one to two display refreshes on each side. Use the camera
procedure in docs/verification/latency-and-fuzz.md for the acceptance number.
"""

from __future__ import annotations

import argparse
import json
import re
import shlex
import statistics
import subprocess
import sys
import time


def clock_offset_ms(samples: int = 40) -> tuple[float, float]:
    """Returns (phone_ms - host_ms, rtt_ms) from the lowest-RTT sample."""
    shell = subprocess.Popen(
        ["adb", "shell"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1
    )
    assert shell.stdin and shell.stdout
    best: tuple[float, float] | None = None
    try:
        for _ in range(samples):
            t0 = time.time_ns()
            shell.stdin.write("date +%s%N\n")
            shell.stdin.flush()
            line = shell.stdout.readline().strip()
            t1 = time.time_ns()
            if not line.isdigit():
                continue
            rtt = (t1 - t0) / 1e6
            offset = (int(line) - (t0 + t1) / 2) / 1e6
            if best is None or rtt < best[1]:
                best = (offset, rtt)
            time.sleep(0.02)
    finally:
        shell.stdin.close()
        shell.terminate()
    if best is None:
        sys.exit("could not read the phone clock over adb")
    return best


def pct(values: list[float], p: float) -> float:
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, int(len(ordered) * p))]


def summary(values: list[float]) -> dict[str, float]:
    if not values:
        return {}
    return {
        "n": len(values),
        "p50": round(statistics.median(values), 1),
        "p95": round(pct(values, 0.95), 1),
        "max": round(max(values), 1),
        "min": round(min(values), 1),
    }


STAT_RE = re.compile(r"OrchardStats[^:]*: (.*)$")
PROBE_RE = re.compile(r"OrchardProbe[^:]*: wallMs=(\d+) host32=(\d+)")
AUDIO_RE = re.compile(r"audio played=(\d+) dropped=(\d+)")


def triple(text: str) -> tuple[float, float, float] | None:
    if text == "-":
        return None
    a, b, c = (float(x) for x in text.split("/"))
    return a, b, c


def parse_stats(lines: list[str]) -> dict[str, object]:
    rows = []
    for line in lines:
        match = STAT_RE.search(line)
        if not match:
            continue
        fields = dict(re.findall(r"(\w+)=(\S+)", match.group(1)))
        rows.append(fields)
    if not rows:
        return {}
    # Ignore the first two seconds (connection and decoder warm-up).
    rows = rows[2:] or rows

    def ints(key: str) -> list[float]:
        return [float(r[key]) for r in rows if key in r]

    def tri(key: str, index: int) -> list[float]:
        out = []
        for r in rows:
            value = triple(r.get(key, "-"))
            if value:
                out.append(value[index])
        return out

    drops = [list(map(int, r["drop"].split("/"))) for r in rows if "drop" in r]
    return {
        "seconds": len(rows),
        "arrived_fps": summary(ints("arr")),
        "decoded_fps": summary(ints("dec")),
        "presented_fps": summary(ints("pres")),
        "stutters_per_s": summary(ints("stutter")),
        "host_skips_per_s": summary(ints("hskip")),
        "pts_gap_max_ms": summary(tri("ptsgap", 2)),
        "video_kbps": summary(ints("vkbps")),
        "audio_kbps": summary(ints("akbps")),
        "arrival_gap_p95_ms": summary(tri("gap", 1)),
        "arrival_gap_max_ms": summary(tri("gap", 2)),
        "queue_delay_p50_ms": summary(tri("qdelay", 0)),
        "queue_delay_p95_ms": summary(tri("qdelay", 1)),
        "queue_delay_max_ms": summary(tri("qdelay", 2)),
        "present_gap_p95_ms": summary(tri("pgap", 1)),
        "present_gap_max_ms": summary(tri("pgap", 2)),
        "arrival_to_release_p95_ms": summary(tri("a2r", 1)),
        "decode_latency_p50_ms": summary(tri("dlat", 0)),
        "decode_latency_p95_ms": summary(tri("dlat", 1)),
        "jitter_buffer_ms": summary(ints("jb")),
        "decoder_queue": summary(ints("dq")),
        "drops_channel_input_waitkey_stale": [sum(d[i] for d in drops) for i in range(4)]
        if drops
        else [],
        "keyframes": sum(int(r.get("key", 0)) for r in rows),
        "udp_nacks": sum(int(r.get("nack", 0)) for r in rows),
        # NACKs that went out as sealed UDP datagrams instead of over TCP.
        "udp_uplink_nacks": sum(int(r.get("unack", 0)) for r in rows),
        # Smoothed NACK-to-repair round trip, sampled once per second.
        "repair_rtt_ms": summary([v for v in ints("rrtt") if v > 0]),
        "udp_keyframe_requests": sum(int(r.get("kreq", 0)) for r in rows),
    }


def parse_probe(
    lines: list[str], offset_ms: float, host_clock_offset_ms: float = 0.0
) -> dict[str, float]:
    values = []
    for line in lines:
        match = PROBE_RE.search(line)
        if not match:
            continue
        phone_ms, host32 = int(match.group(1)), int(match.group(2))
        # `offset_ms` maps the phone clock onto this PC. The barcode is drawn
        # with the streaming host's clock, which may not be NTP-synced to the
        # PC; `host_clock_offset_ms` is host-minus-PC when that skew matters.
        host_now = phone_ms - offset_ms + host_clock_offset_ms
        # Rebuild the full host timestamp from its low 32 bits.
        full = (int(host_now) & ~0xFFFFFFFF) | host32
        if full > host_now + 2**31:
            full -= 2**32
        elif full < host_now - 2**31:
            full += 2**32
        latency = host_now - full
        if -50 < latency < 5000:
            values.append(latency)
    return summary(values)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--label", default="run")
    parser.add_argument(
        "--launch",
        metavar="EXTRAS",
        help=(
            "(re)launch the activity with these `am start` extras, "
            "e.g. \"--ez udp true\"; '' for none"
        ),
    )
    parser.add_argument("--host", default="192.168.1.3")
    parser.add_argument("--port", default="5901")
    parser.add_argument("--pairing-file", default="/tmp/orch-pairing.key")
    parser.add_argument("--json", help="write the result JSON here")
    parser.add_argument("--log-out", help="also save the raw logcat dump here")
    parser.add_argument("--analyze", metavar="LOG", help="only analyze a saved logcat dump")
    parser.add_argument("--offset", type=float, default=0.0, help="clock offset for --analyze")
    parser.add_argument(
        "--host-clock-offset-ms",
        type=float,
        default=0.0,
        help="streaming host clock minus this PC clock, if the machines are not NTP-synced",
    )
    args = parser.parse_args()

    if args.analyze:
        with open(args.analyze, encoding="utf-8") as handle:
            saved = handle.read().splitlines()
        print(
            json.dumps(
                {
                    "stats": parse_stats(saved),
                    "probe_latency_ms": parse_probe(saved, args.offset, args.host_clock_offset_ms),
                },
                indent=2,
            )
        )
        return

    offset, rtt = clock_offset_ms()
    subprocess.run(["adb", "logcat", "-c"], check=True)
    if args.launch is not None:
        subprocess.run(["adb", "shell", "am", "force-stop", "dev.orchardpane.mobile"], check=True)
        time.sleep(1)
        with open(args.pairing_file, encoding="utf-8") as handle:
            pairing = handle.read().strip()
        command = [
            "adb",
            "shell",
            "am",
            "start",
            "-n",
            "dev.orchardpane.mobile/.MainActivity",
            "--es",
            "host",
            args.host,
            "--ei",
            "port",
            args.port,
            "--es",
            "pairing",
            pairing,
            *shlex.split(args.launch),
        ]
        subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    time.sleep(args.seconds)
    log = subprocess.run(
        [
            "adb",
            "logcat",
            "-d",
            "-v",
            "time",
            "OrchardStats:I",
            "OrchardProbe:I",
            "OrchardMobile:I",
            "*:S",
        ],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.splitlines()
    if args.log_out:
        with open(args.log_out, "w", encoding="utf-8") as handle:
            handle.write("\n".join(log))
    offset_end, _rtt_end = clock_offset_ms(20)
    audio = [AUDIO_RE.search(line) for line in log]
    audio = [m for m in audio if m]
    result = {
        "label": args.label,
        "clock_offset_ms": round(offset, 1),
        "clock_rtt_ms": round(rtt, 1),
        "clock_drift_ms": round(offset_end - offset, 1),
        "stats": parse_stats(log),
        "probe_latency_ms": parse_probe(log, (offset + offset_end) / 2, args.host_clock_offset_ms),
        "audio_last": audio[-1].group(0) if audio else None,
        "transport_lines": [
            line for line in log if "streaming" in line or "switching" in line or "OPV2" in line
        ][-5:],
    }
    text = json.dumps(result, indent=2)
    print(text)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as handle:
            handle.write(text)


if __name__ == "__main__":
    main()
