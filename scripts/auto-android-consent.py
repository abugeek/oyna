#!/usr/bin/env python3
import subprocess
import time
import sys
import threading
import re

ADB = "/Users/abugeek/Library/Android/sdk/platform-tools/adb"

def approve_all():
    for cid in range(20):
        cmd = [
            ADB, "shell", "am", "broadcast",
            "-a", "oyna.abugeek.mobile.CONSENT",
            "-d", f"oyna://consent/{cid}/watch",
            "--ei", "consentId", str(cid),
            "--es", "consentAnswer", "watch",
            "oyna.abugeek.mobile"
        ]
        subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

def monitor_logcat(stop_event):
    proc = subprocess.Popen([ADB, "logcat", "-T", "1", "-s", "ScreenHostService", "OynaHost"],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    while not stop_event.is_set():
        line = proc.stdout.readline()
        if not line:
            break
        print(f"[AndroidHost] {line.strip()}", flush=True)
        if "one-off access request" in line or "wants to view" in line:
            print("[AutoConsent] Detected connection request! Approving...", flush=True)
            approve_all()
    proc.terminate()

if __name__ == "__main__":
    stop_event = threading.Event()
    t = threading.Thread(target=monitor_logcat, args=(stop_event,), daemon=True)
    t.start()
    try:
        while True:
            time.sleep(1)
    except KeyboardInterrupt:
        stop_event.set()
