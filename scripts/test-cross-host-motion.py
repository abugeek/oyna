#!/usr/bin/env python3
import subprocess
import time
import json
import re
import sys
import os

ADB = "/Users/abugeek/Library/Android/sdk/platform-tools/adb"
WIN_HOST = os.environ.get("OYNA_WIN_HOST") or sys.exit("Set OYNA_WIN_HOST to the Windows PC's LAN address (see scripts/RIG.md).")
MAC_HOST = os.environ.get("OYNA_MAC_HOST") or sys.exit("Set OYNA_MAC_HOST to the Mac's LAN address (see scripts/RIG.md).")
PORT = 5901

def run_cmd(cmd, timeout=15):
    res = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=timeout)
    return res.stdout.strip()

def ssh_win(cmd, timeout=10):
    return run_cmd(["ssh", os.environ.get("OYNA_WIN_SSH", "win-pc"), cmd], timeout=timeout)

def test_host_stream(host_ip, host_name, duration_sec=8):
    print(f"\n>>> Testing {host_name} ({host_ip}:{PORT}) for {duration_sec}s motion stream...")
    
    # If testing Windows host, start motion task and prepare dialog auto-approval
    if host_ip == WIN_HOST:
        ssh_win("schtasks /run /tn OynaMotion")

    run_cmd([ADB, "shell", "am", "force-stop", "oyna.abugeek.mobile"])
    time.sleep(1)
    run_cmd([ADB, "logcat", "-c"])

    t0 = time.time()
    run_cmd([
        ADB, "shell", "am", "start", "-n", "oyna.abugeek.mobile/.MainActivity",
        "--es", "host", host_ip,
        "--ei", "port", str(PORT),
        "--ez", "oneOff", "true",
        "--ez", "udp", "true",
        "--ez", "showStats", "true"
    ])

    # Poll for dialog approval on Windows if needed
    for _ in range(8):
        if host_ip == WIN_HOST:
            try:
                ssh_win("schtasks /run /tn OynaDialogYes", timeout=3)
            except Exception:
                pass
        time.sleep(1)
        # Check if decoder has configured
        log_check = run_cmd([ADB, "logcat", "-d", "-s", "OynaMobile:I", "OynaStats:I"])
        if "decoder configured" in log_check:
            break

    # Stream for the remainder of duration_sec
    time.sleep(max(1, duration_sec - 4))

    # Collect logcat
    log = run_cmd([ADB, "logcat", "-d", "-v", "time", "OynaMobile:I", "OynaStats:I", "*:S"])
    lines = log.splitlines()

    decoder_line = next((l for l in lines if "decoder configured" in l), None)
    output_fmt_line = next((l for l in lines if "output format" in l), None)
    stats_lines = [l for l in lines if "OynaStats" in l]
    error_lines = [l for l in lines if "error" in l.lower() or "exception" in l.lower()]

    active_stats = [s for s in stats_lines if "vkbps=" in s and not "vkbps=0" in s]

    # Parse last stat
    last_stat = stats_lines[-1] if stats_lines else None
    
    success = decoder_line is not None and len(stats_lines) >= 3

    print(f"  Decoder: {decoder_line.split('): ')[-1] if decoder_line else 'None'}")
    print(f"  Output Format: {output_fmt_line.split('): ')[-1] if output_fmt_line else 'None'}")
    print(f"  Total Stats Reports: {len(stats_lines)}")
    print(f"  Active Motion Reports: {len(active_stats)}")
    if last_stat:
        print(f"  Final Stat Sample: {last_stat.split('): ')[-1]}")
    if error_lines:
        print(f"  Errors/Warnings: {error_lines[:3]}")

    run_cmd([ADB, "shell", "am", "force-stop", "oyna.abugeek.mobile"])
    return {
        "host": host_name,
        "ip": host_ip,
        "success": success,
        "decoder": decoder_line.split("): ")[-1] if decoder_line else None,
        "stats_count": len(stats_lines),
        "active_stats_count": len(active_stats),
        "final_stat": last_stat.split("): ")[-1] if last_stat else None,
    }

def main():
    print("=== OYNA DYNAMIC STREAM & BACK-TO-BACK VERIFICATION ===")
    results = []

    # 4 alternating cycles: Windows -> Mac -> Windows -> Mac
    cycles = [
        (WIN_HOST, "Windows Host (RTX 5070)"),
        (MAC_HOST, "Mac Host (Mac mini M4)"),
        (WIN_HOST, "Windows Host (RTX 5070)"),
        (MAC_HOST, "Mac Host (Mac mini M4)"),
    ]

    for idx, (ip, name) in enumerate(cycles, 1):
        print(f"\n--- CYCLE {idx}/{len(cycles)}: {name} ---")
        res = test_host_stream(ip, name, duration_sec=8)
        results.append(res)
        time.sleep(2)

    print("\n=== FINAL RESULTS SUMMARY ===")
    print(json.dumps(results, indent=2))
    passed = sum(1 for r in results if r["success"])
    print(f"\nPassed {passed}/{len(cycles)} cycles.")
    if passed == len(cycles):
        print("SUCCESS: All mobile back-to-back and motion streaming cycles PASSED!")
        sys.exit(0)
    else:
        print("FAILED: Some cycles did not pass.")
        sys.exit(1)

if __name__ == "__main__":
    main()
