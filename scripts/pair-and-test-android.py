#!/usr/bin/env python3
import subprocess
import time
import threading
import xml.etree.ElementTree as ET
import os
import sys

ANDROID_HOST = os.environ.get("OYNA_ANDROID_HOST") or sys.exit("Set OYNA_ANDROID_HOST to the Android phone's LAN address (see scripts/RIG.md).")

ADB = "/Users/abugeek/Library/Android/sdk/platform-tools/adb"

def auto_confirm(stop_event):
    while not stop_event.is_set():
        time.sleep(0.5)
        # Check if button1 is visible on screen
        res = subprocess.run([ADB, "shell", "uiautomator", "dump", "/sdcard/pair_dump.xml"],
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if res.returncode != 0:
            continue
        xml_out = subprocess.run([ADB, "shell", "cat", "/sdcard/pair_dump.xml"],
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        if "Compare the codes" in xml_out.stdout or "button1" in xml_out.stdout:
            try:
                root = ET.fromstring(xml_out.stdout)
                for node in root.iter('node'):
                    if node.attrib.get('resource-id') == 'android:id/button1' or node.attrib.get('text') == 'They match':
                        bounds = node.attrib.get('bounds') # [x1,y1][x2,y2]
                        if bounds:
                            parts = bounds.replace('][', ',').replace('[', '').replace(']', '').split(',')
                            x = (int(parts[0]) + int(parts[2])) // 2
                            y = (int(parts[1]) + int(parts[3])) // 2
                            print(f"[AutoConfirm] Tapping 'They match' at ({x}, {y})", flush=True)
                            subprocess.run([ADB, "shell", "input", "tap", str(x), str(y)])
                            time.sleep(1)
                            return
            except Exception as e:
                pass

if __name__ == "__main__":
    stop_event = threading.Event()
    t = threading.Thread(target=auto_confirm, args=(stop_event,), daemon=True)
    t.start()
    
    print(f"[PairTest] Running pair_remote against Android ({ANDROID_HOST}:5901)...")
    cmd = ["cargo", "run", "-p", "oyna-device", "--example", "pair_remote", "--", ANDROID_HOST, "5901"]
    proc = subprocess.run(cmd, text=True)
    stop_event.set()
    sys_exit = proc.returncode
    print(f"[PairTest] Exit code: {sys_exit}")
