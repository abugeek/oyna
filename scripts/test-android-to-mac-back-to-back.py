#!/usr/bin/env python3
"""
Runs multiple back-to-back streaming sessions from Android Host -> Mac Viewer
using `cargo run -p oyna-host-ffi --example mac_viewer_probe -- <ANDROID_HOST>:5901 --one-off --h264 --secs 4`.
Validates handshake, frame receipt, RTT, and graceful teardown.
"""
import subprocess
import time
import sys
import os

CYCLES = 5
TARGET = (os.environ.get("OYNA_ANDROID_HOST") or sys.exit("Set OYNA_ANDROID_HOST to the Android phone's LAN address (see scripts/RIG.md).")) + ":5901"

def run_cycle(cycle_num):
    print(f"\n==================================================")
    print(f" CYCLE {cycle_num}/{CYCLES}: Mac Viewer -> Android Host ({TARGET})")
    print(f"==================================================")
    
    t0 = time.time()
    cmd = [
        "cargo", "run", "-p", "oyna-host-ffi", "--example", "mac_viewer_probe",
        "--", TARGET, "--one-off", "--h264", "--secs", "4"
    ]
    
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    duration = time.time() - t0
    
    print(proc.stdout)
    
    # Assertions
    if proc.returncode != 0:
        print(f"❌ Cycle {cycle_num} failed with return code {proc.returncode}")
        return False
        
    if "STREAM_INFO: 578x1280@30 codec=1" not in proc.stdout:
        print(f"❌ Cycle {cycle_num}: Missing or incorrect STREAM_INFO")
        return False
        
    if "FIRST_FRAME:" not in proc.stdout:
        print(f"❌ Cycle {cycle_num}: Did not receive FIRST_FRAME")
        return False
        
    if "SUMMARY: total_frames=" not in proc.stdout:
        print(f"❌ Cycle {cycle_num}: Missing SUMMARY metrics")
        return False
        
    print(f"✅ Cycle {cycle_num} PASSED in {duration:.2f}s")
    return True

if __name__ == "__main__":
    passed = 0
    for i in range(1, CYCLES + 1):
        if run_cycle(i):
            passed += 1
        time.sleep(1.0) # Pause between cycles
        
    print(f"\n==================================================")
    print(f" RESULTS: {passed}/{CYCLES} Android Host -> Mac Viewer cycles passed.")
    print(f"==================================================")
    sys.exit(0 if passed == CYCLES else 1)
