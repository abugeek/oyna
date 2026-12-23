#!/usr/bin/env python3
"""Summarise touch.csv logs: touches noticed, false alarms, and the RSSI and
bump strengths seen, to choose the closeness and bump limits. Usage: analyze.py LOG..."""
import sys
from statistics import median


def summarise(lines):
    lines = list(lines)
    starts = [i for i, line in enumerate(lines) if ",start," in line]
    lines = lines[starts[-1] + 1:] if starts else lines  # only the latest run of the app counts
    phase, rounds, false_s, false_hits = None, [], 0.0, 0
    rssi = {"apart": [], "touch": [], "false": []}
    peaks, waits = [], []
    began = 0
    for line in lines:
        at, event, *rest = line.strip().split(",")
        at = int(at)
        if event == "trial":
            if phase == "false":
                false_s += (at - began) / 1000
            phase = rest[0] if rest[0] != "end" else None
            began = at
            if phase == "touch":
                rounds.append(False)
                peaks.append(0.0)
        elif event == "rssi" and phase:
            rssi[phase].append(int(rest[1]))
        elif event == "jerk" and phase == "touch":
            peaks[-1] = max(peaks[-1], float(rest[0]))
        elif event == "match":
            if phase == "touch" and not rounds[-1]:
                rounds[-1] = True
                waits.append(int(rest[2]))
            elif phase == "false":
                false_hits += 1
    if (rounds or false_s) and not any(rssi.values()):
        return {"invalid": "no other device was heard"}
    return {"touches": len(rounds), "noticed": sum(rounds), "false_alarms": false_hits,
            "false_seconds": round(false_s), "bump_to_match_ms": median(waits) if waits else None,
            "rssi": {k: spread(v) for k, v in rssi.items()}, "touch_jerk_g": spread(peaks)}


def spread(values):
    """(10th percentile, median, 90th percentile)."""
    values = sorted(values)
    return tuple(values[int(len(values) * q)] for q in (0.1, 0.5, 0.9)) if values else None


def selftest():
    got = summarise("""1000,start,A,1
2000,trial,apart,1
2100,rssi,B,-60
5000,trial,touch,1
5100,rssi,B,-35
5200,jerk,0.80
5300,match,B,-35,120
5400,match,B,-35,90
7500,trial,touch,2
9000,trial,end,1
10000,trial,false,0
11000,match,B,-40,10
70000,trial,end,1""".splitlines())
    assert (got["touches"], got["noticed"], got["false_alarms"], got["false_seconds"]) == (2, 1, 1, 60), got
    assert got["bump_to_match_ms"] == 120 and got["rssi"]["touch"] == (-35, -35, -35), got
    alone = summarise(["1,start,A,1", "2,trial,false,0", "60002,trial,end,0"])
    assert "invalid" in alone, alone  # silence is not a pass
    print("analyze.py ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--selftest"]:
        selftest()
    else:
        for path in sys.argv[1:]:
            with open(path) as log:
                print(path)
                for key, value in summarise(log).items():
                    print(f"  {key}: {value}")
