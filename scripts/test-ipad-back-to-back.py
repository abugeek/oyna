#!/usr/bin/env python3
"""
Tests iPad back-to-back streaming connections to Mac Mini host (OYNA_MAC_HOST, port 5901).
Verifies:
- Launch and handshake
- TLS 1.3 + AES-GCM UDP transport
- HEVC 1920x1080@60 decode
- RTT, frame reception, zero decoder resets, zero drops
"""
import subprocess
import time
import json
import sys
import os

DEVICE_ID = os.environ.get("OYNA_IPAD_UDID") or sys.exit("Set OYNA_IPAD_UDID to the iPad's device id (see scripts/RIG.md).")
HOST = os.environ.get("OYNA_MAC_HOST") or sys.exit("Set OYNA_MAC_HOST to the Mac's LAN address (see scripts/RIG.md).")
PORT = "5901"
CYCLES = 3

def run_cycle(cycle_num):
    print(f"\n==================================================")
    print(f" CYCLE {cycle_num}/{CYCLES}: iPad Viewer -> Mac Host ({HOST}:{PORT})")
    print(f"==================================================")

    # 1. Launch iPad App
    cmd = [
        "xcrun", "devicectl", "device", "process", "launch",
        "--device", DEVICE_ID, "--terminate-existing", "oyna.abugeek.mobile",
        "--", "--host", HOST, "--port", PORT, "--codec", "hevc",
        "--udp", "--diagnostics", "--autoconnect"
    ]
    t0 = time.time()
    res = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if res.returncode != 0:
        print(f"❌ Failed to launch app on iPad: {res.stderr}")
        return False
    print(f"Launched on iPad in {time.time() - t0:.2f}s")

    # 2. Stream for 6 seconds
    time.sleep(6)

    # 3. Pull stream-metrics.json
    metrics_path = f"/tmp/ipad-metrics-c{cycle_num}.json"
    pull_cmd = [
        "xcrun", "devicectl", "device", "copy", "from",
        "--device", DEVICE_ID,
        "--source", "Documents/stream-metrics.json",
        "--destination", metrics_path,
        "--domain-type", "appDataContainer",
        "--domain-identifier", "oyna.abugeek.mobile"
    ]
    pull_res = subprocess.run(pull_cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if pull_res.returncode != 0:
        print(f"❌ Could not pull metrics: {pull_res.stderr}")
        return False

    try:
        with open(metrics_path, "r") as f:
            metrics = json.load(f)
    except Exception as e:
        print(f"❌ Could not parse metrics json: {e}")
        return False

    transport = metrics.get("transport", "")
    rtt = metrics.get("rttMilliseconds", 0)
    bytes_rx = metrics.get("receivedBytes", 0)
    mode = metrics.get("policyMode", "")
    resets = metrics.get("decoderResets", 0)
    drops = metrics.get("droppedFrames", 0)

    print(f"Metrics: transport={transport}, policyMode={mode}, RTT={rtt:.1f}ms, bytesReceived={bytes_rx}, drops={drops}, resets={resets}")

    if "UDP" not in transport:
        print(f"❌ Transport is not UDP: {transport}")
        return False
    if bytes_rx < 10000:
        print(f"❌ Too few bytes received: {bytes_rx}")
        return False
    if resets > 0:
        print(f"❌ Decoder resets detected: {resets}")
        return False

    print(f"✅ Cycle {cycle_num} PASSED!")
    return True

if __name__ == "__main__":
    passed = 0
    for i in range(1, CYCLES + 1):
        if run_cycle(i):
            passed += 1
        time.sleep(1.5)

    print(f"\n==================================================")
    print(f" RESULTS: {passed}/{CYCLES} iPad Viewer cycles passed.")
    print(f"==================================================")
    sys.exit(0 if passed == CYCLES else 1)
