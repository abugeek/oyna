#!/usr/bin/env python3
import subprocess
import time
import json
import re
import sys
import os

ADB = "/Users/abugeek/Library/Android/sdk/platform-tools/adb"
HOST = os.environ.get("OYNA_MAC_HOST") or sys.exit("Set OYNA_MAC_HOST to the Mac's LAN address (see scripts/RIG.md).")
PORT = 5901
CYCLES = 5

def run(cmd):
    return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True)

print(f"Starting Android {CYCLES}-cycle back-to-back connection test to {HOST}:{PORT}...")

results = []

for cycle in range(1, CYCLES + 1):
    print(f"\n--- CYCLE {cycle} ---")
    run([ADB, "shell", "am", "force-stop", "oyna.abugeek.mobile"])
    time.sleep(1)
    run([ADB, "logcat", "-c"])

    t0 = time.time()
    run([
        ADB, "shell", "am", "start", "-n", "oyna.abugeek.mobile/.MainActivity",
        "--es", "host", HOST,
        "--ei", "port", str(PORT),
        "--ez", "oneOff", "true",
        "--ez", "udp", "true",
        "--ez", "showStats", "true"
    ])

    # Wait for stream to establish and run for 6 seconds
    time.sleep(6)
    duration = time.time() - t0

    # Read logcat
    log = subprocess.run(
        [ADB, "logcat", "-d", "-v", "time", "OynaMobile:I", "OynaStats:I", "*:S"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
    ).stdout

    lines = log.splitlines()
    first_frame_line = None
    codec_line = None
    stats_lines = []

    for line in lines:
        if "decoder configured" in line:
            codec_line = line
        elif "output format" in line and not first_frame_line:
            first_frame_line = line
        elif "OynaStats" in line:
            stats_lines.append(line)

    connected = any(f"start {HOST}" in l for l in lines)
    streaming = len(stats_lines) > 0

    last_stat = stats_lines[-1] if stats_lines else "None"
    print(f"  Connected: {connected}")
    print(f"  Decoder: {codec_line.split('): ')[-1] if codec_line else 'Not configured'}")
    print(f"  Streaming: {streaming}")
    print(f"  Stats count: {len(stats_lines)}")
    print(f"  Latest stats: {last_stat.split('): ')[-1] if stats_lines else 'None'}")

    results.append({
        "cycle": cycle,
        "connected": connected,
        "streaming": streaming,
        "stats_count": len(stats_lines),
        "codec": codec_line.split('): ')[-1] if codec_line else None,
        "last_stat": last_stat.split('): ')[-1] if stats_lines else None,
    })

run([ADB, "shell", "am", "force-stop", "oyna.abugeek.mobile"])
print("\n=== SUMMARY ===")
print(json.dumps(results, indent=2))

success_count = sum(1 for r in results if r["connected"] and r["streaming"])
print(f"\nPassed {success_count}/{CYCLES} cycles.")
if success_count == CYCLES:
    print("ALL ANDROID CYCLES PASSED!")
else:
    sys.exit(1)
