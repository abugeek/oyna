#!/usr/bin/env python3
"""
Oyna Multi-Platform Live Rig End-to-End Test Suite.

Exercises real hardware back-to-back across Windows (host/generator), Mac Mini
(macOS host + USB orchestrator), Android phone, iPad Air, and iPhone:
  1. Windows -> Android (60 FPS motion, stereo audio endpoint & playback verification,
     rapid pointer/swipe injection, zero false-positive >150ms stall banners).
  2. Windows -> Android static idle (zero false-alarm >150ms Wi-Fi stall banners).
  3. Windows -> Android back-to-back reconnect reliability (3 consecutive cycles).
  4. Mac Mini -> Android (isolated macOS host -> Android H.264 UDP streaming & decode health).
  5. Windows -> iPad (HEVC UDP) & Mac Mini -> iPad (H.264 UDP) metrics verification.
  6. Windows -> iPhone (when unlocked).

Saves full host/client logs, parsed per-second telemetry, and summary.json to
`rig/e2e-reports/<timestamp>/`.

The rig's own addresses and device ids come from the environment (see
`scripts/RIG.md`): OYNA_MAC_HOST, OYNA_ANDROID_SERIAL, OYNA_IPAD_UDID and
OYNA_IPHONE_UDID are required; OYNA_WIN_HOST is used when the Windows LAN
address cannot be detected, and OYNA_MAC_SSH names the Mac's ssh alias.
"""

from __future__ import annotations

import argparse
import datetime
import json
import os
import re
import socket
import statistics
import subprocess
import sys
import time
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Optional

ROOT = Path(__file__).resolve().parent.parent
ADB = "/Users/abugeek/Library/Android/sdk/platform-tools/adb"
ANDROID_SERIAL = os.environ.get("OYNA_ANDROID_SERIAL", "")
ANDROID_PKG = "oyna.abugeek.android"
ANDROID_COMPONENT = "oyna.abugeek.android/oyna.abugeek.mobile.MainActivity"
IOS_BUNDLE_ID = "oyna.abugeek.ios"
IPAD_UDID = os.environ.get("OYNA_IPAD_UDID", "")
IPHONE_UDID = os.environ.get("OYNA_IPHONE_UDID", "")
SSH_TARGET = os.environ.get("OYNA_MAC_SSH", "macmini-lan")
MAC_IP = os.environ.get("OYNA_MAC_HOST", "")
MAC_HOST_BIN = "/Applications/Oyna.app/Contents/MacOS/oyna-host"
MAC_TEST_PORT = 5912


@dataclass
class ScenarioResult:
    name: str
    status: str  # PASS | FAIL | SKIP
    duration_s: float = 0.0
    summary: str = ""
    metrics: dict = field(default_factory=dict)
    failures: list[str] = field(default_factory=list)


def detect_win_lan_ip() -> str:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        s.connect((MAC_IP, 80))
        return s.getsockname()[0]
    except OSError:
        fallback = os.environ.get("OYNA_WIN_HOST", "")
        if not fallback:
            raise SystemExit("Could not detect this PC's LAN address; set OYNA_WIN_HOST.")
        return fallback
    finally:
        s.close()


def tcp_reachable(host: str, port: int, timeout: float = 3.5) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("0.0.0.0", 0))
        return int(s.getsockname()[1])


def ssh_mac(cmd: str, timeout: int = 30) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", SSH_TARGET, cmd],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        timeout=timeout,
    )


def adb_cmd(args: list[str], timeout: int = 20) -> subprocess.CompletedProcess[str]:
    quoted = " ".join(
        f"'{a}'" if any(c in a for c in " *?\"'$()&|;<>") else a
        for a in [ADB, "-s", ANDROID_SERIAL, *args]
    )
    return ssh_mac(quoted, timeout=timeout)


def check_android_connected() -> tuple[bool, str]:
    try:
        res = ssh_mac(f"{ADB} devices 2>&1 || true", timeout=10)
    except Exception as exc:
        return False, f"adb check failed: {exc}"
    out = res.stdout + res.stderr
    for line in out.splitlines():
        if line.startswith(ANDROID_SERIAL) and "\tdevice" in line:
            return True, "connected"
    return False, f"HONOR X8 ({ANDROID_SERIAL}) offline / not attached to {SSH_TARGET}"


def check_ios_unlocked(udid: str) -> tuple[bool, str]:
    res = ssh_mac(
        f"xcrun devicectl device info lockState --device {udid} --timeout 8 2>&1 || true",
        timeout=15,
    )
    out = res.stdout + res.stderr
    if "passcodeRequired: false" in out:
        return True, "unlocked"
    if "passcodeRequired: true" in out:
        return False, "locked (passcodeRequired: true)"
    return False, f"unavailable ({out.strip()[:120]})"


def start_win_motion() -> None:
    subprocess.run(
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(ROOT / "rig" / "anim.ps1"),
            "start",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=15,
    )


def stop_win_motion() -> None:
    subprocess.run(
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(ROOT / "rig" / "anim.ps1"),
            "stop",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=15,
    )


def start_win_tone() -> subprocess.Popen[str]:
    return subprocess.Popen(
        [
            "powershell",
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            str(ROOT / "rig" / "tone.ps1"),
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        text=True,
    )


def stop_process(proc: Optional[subprocess.Popen[str]]) -> None:
    if proc is None:
        return
    try:
        proc.terminate()
        proc.wait(timeout=4)
    except Exception:
        try:
            proc.kill()
        except Exception:
            pass


def parse_probe_json(stdout: str) -> Optional[dict]:
    for line in reversed(stdout.splitlines()):
        if line.startswith("JSON_RESULT:"):
            return json.loads(line[len("JSON_RESULT:") :])
    return None


def strip_ansi(text: str) -> str:
    return re.sub(r"\x1b\[[0-9;]*m", "", text)


def check_win_host_log(win_log: str, failures: list[str], check_input: bool = True) -> dict[str, int]:
    clean = strip_ansi(win_log)
    mic_owned = False
    for line in clean.splitlines():
        low = line.lower()
        if (
            "audio: endpoint is producing the mix" in low
            or "using physical default audio render endpoint exclusively" in low
        ) and ("microphone" in low or "fifine" in low):
            mic_owned = True
    if mic_owned:
        failures.append("Windows host captured a microphone endpoint instead of system speakers!")

    if "audio:" not in clean.lower() and "audio render endpoint" not in clean.lower():
        failures.append("Windows host log did not record audio initialization")
    if check_input and "input: mouse" not in clean.lower():
        failures.append("Windows host did not log injected pointer events (input: mouse)")

    abr_decreases = sum(
        1 for line in clean.splitlines() if "ABR reconfiguring" in line and "Decrease" in line
    )
    retransmits = 0
    uplink_nacks = 0
    for line in reversed(clean.splitlines()):
        if "OYN2 sender stats at session end" in line or "OYN2 sender stats" in line:
            rt_m = re.search(r"\bretransmits=(\d+)", line)
            un_m = re.search(r"\buplink_nacks=(\d+)", line)
            if rt_m:
                retransmits = int(rt_m.group(1))
            if un_m:
                uplink_nacks = int(un_m.group(1))
            break
    return {
        "abr_decreases": abr_decreases,
        "host_retransmits": retransmits,
        "host_uplink_nacks": uplink_nacks,
    }


def parse_oyna_stats(log_text: str) -> list[dict]:
    rows = []
    for line in log_text.splitlines():
        if "OynaStats" not in line or "arr=" not in line:
            continue
        arr_m = re.search(r"\barr=(\d+)", line)
        src_m = re.search(r"\bsrc=(\d+)", line)
        vkbps_m = re.search(r"\bvkbps=(\d+)", line)
        akbps_m = re.search(r"\bakbps=(\d+)", line)
        pres_m = re.search(r"\bpres=(\d+)", line)
        stutter_m = re.search(r"\bstutter=(\d+)", line)
        drop_m = re.search(r"\bdrop=([0-9/]+)", line)
        dgram_m = re.search(r"\bdgram=(\d+)", line)
        nack_m = re.search(r"\bnack=(\d+)", line)
        rrtt_m = re.search(r"\brrtt=(\d+)", line)
        transport = "unknown"
        if "udp arr=" in line or " dgram=" in line:
            transport = "udp"
        elif "tcp arr=" in line or "tls/tcp" in line.lower():
            transport = "tcp"
        rows.append(
            {
                "transport": transport,
                "arr": int(arr_m.group(1)) if arr_m else 0,
                "src": int(src_m.group(1)) if src_m else 0,
                "vkbps": int(vkbps_m.group(1)) if vkbps_m else 0,
                "akbps": int(akbps_m.group(1)) if akbps_m else 0,
                "pres": int(pres_m.group(1)) if pres_m else 0,
                "stutter": int(stutter_m.group(1)) if stutter_m else 0,
                "drop": drop_m.group(1) if drop_m else "",
                "dgram": int(dgram_m.group(1)) if dgram_m else 0,
                "nack": int(nack_m.group(1)) if nack_m else 0,
                "rrtt": int(rrtt_m.group(1)) if rrtt_m else 0,
                "raw": line.strip(),
            }
        )
    return rows


def launch_android_viewer(
    host: str, port: int, pairing_code: Optional[str] = None, fps: int = 60, codec: str = "h264"
) -> None:
    adb_cmd(["shell", "am", "force-stop", ANDROID_PKG])
    time.sleep(0.5)
    adb_cmd(["logcat", "-c"])
    cmd = [
        "shell",
        "am",
        "start",
        "-n",
        ANDROID_COMPONENT,
        "--es",
        "host",
        host,
        "--ei",
        "port",
        str(port),
        "--es",
        "codec",
        codec,
        "--ez",
        "skipUnlock",
        "true",
        "--ez",
        "udp",
        "true",
        "--ez",
        "showStats",
        "true",
        "--ei",
        "fps",
        str(fps),
    ]
    if pairing_code:
        cmd.extend(["--es", "pairing", pairing_code])
    else:
        cmd.extend(["--ez", "oneOff", "true"])
    res = adb_cmd(cmd)
    if res.returncode != 0 or "Error" in (res.stdout + res.stderr):
        raise RuntimeError(f"adb start failed: {res.stdout} {res.stderr}")


def pull_android_logcat() -> str:
    res = adb_cmd(
        [
            "logcat",
            "-d",
            "-v",
            "time",
            "Oyna:I",
            "OynaMobile:I",
            "OynaStats:I",
            "StreamClient:I",
            "AndroidRuntime:E",
            "*:S",
        ]
    )
    return res.stdout


def wait_android_first_frame(timeout_s: float = 12.0) -> tuple[bool, float, str]:
    t0 = time.monotonic()
    last_log = ""
    while time.monotonic() - t0 < timeout_s:
        last_log = pull_android_logcat()
        if "firstFrame" in last_log or "output format" in last_log:
            return True, time.monotonic() - t0, last_log
        time.sleep(0.5)
    return False, time.monotonic() - t0, last_log


def start_win_host(
    port: int, log_path: Path, key_path: Path, device_dir: Path
) -> tuple[subprocess.Popen[str], str]:
    exe = ROOT / "target" / "release" / "oyna-win-host.exe"
    if not exe.exists():
        raise FileNotFoundError(f"Missing release host binary: {exe}")
    device_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.setdefault("RUST_LOG", "info")
    handle = open(log_path, "w", encoding="utf-8", errors="replace")
    proc = subprocess.Popen(
        [
            str(exe),
            "--port",
            str(port),
            "--fps",
            "60",
            "--bitrate",
            "12000",
            "--audio-redundancy",
            "2",
            "--log-input",
            "--device-dir",
            str(device_dir),
            "--pairing-key-file",
            str(key_path),
        ],
        stdout=handle,
        stderr=subprocess.STDOUT,
        text=True,
        env=env,
    )
    t0 = time.monotonic()
    while time.monotonic() - t0 < 8.0:
        if tcp_reachable("127.0.0.1", port, timeout=0.5) and key_path.exists():
            code = key_path.read_text(encoding="utf-8").strip()
            if code:
                return proc, code
        if proc.poll() is not None:
            handle.flush()
            raise RuntimeError(f"oyna-win-host exited early ({proc.returncode}): see {log_path}")
        time.sleep(0.2)
    stop_process(proc)
    raise RuntimeError(f"oyna-win-host did not listen on {port} within 8s")


_MAC_HOST_PROCS: dict[int, subprocess.Popen[str]] = {}


def start_mac_mock_host(port: int) -> tuple[str, str]:
    remote_key = f"/tmp/rig-mac-{port}.key"
    remote_clip = "/tmp/rig-mac-clip.h264"
    remote_log = f"/tmp/rig-mac-{port}.log"
    prep_cmd = (
        f"pkill -f MockRigHostTests 2>/dev/null || true; "
        f"pkill -f OynaHostPackageTests 2>/dev/null || true; "
        f"rm -rf {remote_key} {remote_key}.identity {remote_log} /tmp/rig-mac-{port}.pid && "
        f"if [ ! -f {remote_clip} ]; then {MAC_HOST_BIN} --encodetest --seconds 2 --out {remote_clip} >/dev/null 2>&1; fi"
    )
    prep = ssh_mac(prep_cmd, timeout=20)
    if prep.returncode != 0:
        raise RuntimeError(f"Failed to prepare Mac test host: {prep.stderr or prep.stdout}")

    # Keep the SSH session open while MockRigHostTests runs: macOS revokes Local Network
    # UDP permissions (causing EPIPE errno 32) once a detached nohup SSH session exits.
    run_cmd = (
        f"cd ~/projects/rust/oyna/macos-host && "
        f"OYNA_MAC_RIG_HOST=1 OYNA_RIG_PORT={port} OYNA_RIG_KEY_FILE={remote_key} "
        f"OYNA_RIG_CLIP={remote_clip} OYNA_RIG_DURATION=45 "
        f"swift test --filter MockRigHostTests > {remote_log} 2>&1"
    )
    proc = subprocess.Popen(
        ["ssh", "-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", SSH_TARGET, run_cmd],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        text=True,
    )
    _MAC_HOST_PROCS[port] = proc
    t0 = time.monotonic()
    while time.monotonic() - t0 < 25.0:
        if tcp_reachable(MAC_IP, port, timeout=0.6):
            key_res = ssh_mac(f"cat {remote_key} 2>/dev/null || true", timeout=5)
            code = key_res.stdout.strip()
            if code:
                return code, remote_key
        if proc.poll() is not None:
            break
        time.sleep(0.4)
    stop_mac_mock_host(port)
    log_tail = ssh_mac(f"tail -n 30 {remote_log} 2>/dev/null || true", timeout=5).stdout
    raise RuntimeError(f"Mac test host did not listen on {MAC_IP}:{port} within 25s.\n{log_tail}")


def stop_mac_mock_host(port: int, local_log: Optional[Path] = None) -> None:
    proc = _MAC_HOST_PROCS.pop(port, None)
    stop_process(proc)
    pid_file = f"/tmp/rig-mac-{port}.pid"
    remote_log = f"/tmp/rig-mac-{port}.log"
    ssh_mac(
        f"if [ -f {pid_file} ]; then kill $(cat {pid_file}) 2>/dev/null || true; rm -f {pid_file}; fi; "
        f"pkill -f MockRigHostTests 2>/dev/null || true; pkill -f OynaHostPackageTests 2>/dev/null || true",
        timeout=10,
    )
    if local_log is not None:
        scp_res = subprocess.run(
            ["scp", "-q", f"{SSH_TARGET}:{remote_log}", str(local_log)],
            capture_output=True,
            text=True,
        )
        if scp_res.returncode != 0:
            local_log.write_text(
                f"Failed to fetch remote Mac log {remote_log} (rc={scp_res.returncode}): {scp_res.stderr}\n",
                encoding="utf-8",
            )


def run_win_to_android_motion_audio_input(win_ip: str, win_port: int, out_dir: Path) -> ScenarioResult:
    ok_dev, dev_desc = check_android_connected()
    if not ok_dev:
        return ScenarioResult(name="win_to_android_motion_audio_input", status="SKIP", summary=dev_desc)
    t0 = time.monotonic()
    failures: list[str] = []
    win_log_path = out_dir / "win_host_android_motion.log"
    key_path = out_dir / "win_motion_rig.key"
    dev_dir = out_dir / "win_motion_device"
    host_proc: Optional[subprocess.Popen[str]] = None
    tone_proc: Optional[subprocess.Popen[str]] = None
    log_text = ""
    connect_s = 0.0

    try:
        host_proc, pairing_code = start_win_host(win_port, win_log_path, key_path, dev_dir)
        start_win_motion()
        tone_proc = start_win_tone()
        time.sleep(0.8)

        launch_android_viewer(win_ip, win_port, pairing_code=pairing_code, fps=60)
        ok_first, connect_s, _ = wait_android_first_frame(timeout_s=12.0)
        if not ok_first:
            failures.append("Android did not decode firstFrame within 12s")

        # Hardcore rapid taps + drags + back-and-forth pointer bursts on the video SurfaceView ([0,890][1080,1497])
        for _ in range(4):
            adb_cmd(["shell", "input", "swipe", "240", "1180", "840", "1180", "120"])
            adb_cmd(["shell", "input", "tap", "540", "1180"])
            adb_cmd(["shell", "input", "swipe", "840", "1180", "240", "1180", "120"])

        time.sleep(6.0)
        log_text = pull_android_logcat()
        (out_dir / "android_win_motion.log").write_text(log_text, encoding="utf-8", errors="replace")
        adb_cmd(["shell", "am", "force-stop", ANDROID_PKG])
    finally:
        stop_process(tone_proc)
        stop_win_motion()
        stop_process(host_proc)

    win_log = win_log_path.read_text(encoding="utf-8", errors="replace") if win_log_path.exists() else ""
    stats = parse_oyna_stats(log_text)
    active = [s for s in stats if s["vkbps"] > 0 or s["arr"] > 0]
    med_arr = statistics.median([s["arr"] for s in active]) if active else 0
    med_pres = statistics.median([s["pres"] for s in active]) if active else 0
    max_akbps = max([s["akbps"] for s in stats], default=0)
    total_stutters = sum(s["stutter"] for s in active)
    total_nacks = sum(s["nack"] for s in active)
    transports = {s["transport"] for s in active}

    if not active:
        failures.append("No active OynaStats samples recorded")
    if "udp" not in transports:
        failures.append(f"Expected UDP transport, observed {sorted(transports)}")
    if med_arr < 45:
        failures.append(f"Arrived FPS median too low under motion: {med_arr:.1f} (< 45)")
    if med_pres < 45:
        failures.append(f"Presented FPS median too low under motion: {med_pres:.1f} (< 45)")
    if max_akbps <= 0:
        failures.append("No audio bitrate observed on Android (akbps == 0)")
    if "repeated radio stalls" in log_text:
        failures.append("Unexpected >150ms radio stall warning fired during local motion")
    if "FATAL EXCEPTION" in log_text:
        failures.append("Android FATAL EXCEPTION in logcat")

    host_metrics = check_win_host_log(win_log, failures, check_input=True)

    return ScenarioResult(
        name="win_to_android_motion_audio_input",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=(
            f"arr_med={med_arr:.0f}fps pres_med={med_pres:.0f}fps akbps_max={max_akbps} "
            f"stutters={total_stutters} nacks={total_nacks} abr_dec={host_metrics['abr_decreases']} "
            f"transport={','.join(sorted(transports))}"
        ),
        metrics={
            "connect_s": round(connect_s, 2),
            "median_arr_fps": med_arr,
            "median_pres_fps": med_pres,
            "max_audio_kbps": max_akbps,
            "total_stutters": total_stutters,
            "total_nacks": total_nacks,
            **host_metrics,
            "transports": sorted(transports),
            "samples": len(stats),
        },
        failures=failures,
    )


def run_win_to_android_idle(win_ip: str, win_port: int, out_dir: Path) -> ScenarioResult:
    ok_dev, dev_desc = check_android_connected()
    if not ok_dev:
        return ScenarioResult(name="win_to_android_idle_no_false_banner", status="SKIP", summary=dev_desc)
    t0 = time.monotonic()
    failures: list[str] = []
    win_log_path = out_dir / "win_host_android_idle.log"
    key_path = out_dir / "win_idle_rig.key"
    dev_dir = out_dir / "win_idle_device"
    host_proc: Optional[subprocess.Popen[str]] = None
    log_text = ""

    try:
        stop_win_motion()
        host_proc, pairing_code = start_win_host(win_port, win_log_path, key_path, dev_dir)
        launch_android_viewer(win_ip, win_port, pairing_code=pairing_code, fps=60)
        ok_first, _, _ = wait_android_first_frame(timeout_s=12.0)
        if not ok_first:
            failures.append("Android idle connect did not decode firstFrame")
        time.sleep(9.0)
        log_text = pull_android_logcat()
        (out_dir / "android_win_idle.log").write_text(log_text, encoding="utf-8", errors="replace")
        adb_cmd(["shell", "am", "force-stop", ANDROID_PKG])
    finally:
        stop_process(host_proc)

    if "repeated radio stalls" in log_text:
        failures.append("False-alarm >150ms radio stall warning fired on idle desktop")
    if "FATAL EXCEPTION" in log_text:
        failures.append("Android FATAL EXCEPTION in logcat")

    stats = parse_oyna_stats(log_text)
    if not stats:
        failures.append("No OynaStats recorded during idle session")

    return ScenarioResult(
        name="win_to_android_idle_no_false_banner",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=f"stats={len(stats)} false_stall_warnings={'yes' if 'repeated radio stalls' in log_text else 'no'}",
        metrics={"samples": len(stats)},
        failures=failures,
    )


def run_android_back_to_back(win_ip: str, win_port: int, out_dir: Path) -> ScenarioResult:
    ok_dev, dev_desc = check_android_connected()
    if not ok_dev:
        return ScenarioResult(name="android_back_to_back_reconnects", status="SKIP", summary=dev_desc)
    t0 = time.monotonic()
    failures: list[str] = []
    win_log_path = out_dir / "win_host_b2b.log"
    key_path = out_dir / "win_b2b_rig.key"
    dev_dir = out_dir / "win_b2b_device"
    host_proc: Optional[subprocess.Popen[str]] = None
    connect_times: list[float] = []

    try:
        host_proc, pairing_code = start_win_host(win_port, win_log_path, key_path, dev_dir)
        start_win_motion()
        for cycle in range(1, 4):
            launch_android_viewer(win_ip, win_port, pairing_code=pairing_code, fps=60)
            ok_first, elapsed, _ = wait_android_first_frame(timeout_s=12.0)
            time.sleep(2.5)
            log_text = pull_android_logcat()
            (out_dir / f"android_b2b_c{cycle}.log").write_text(log_text, encoding="utf-8", errors="replace")
            stats = parse_oyna_stats(log_text)
            if not ok_first:
                failures.append(f"Cycle {cycle}: missed firstFrame")
            if elapsed > 4.0:
                failures.append(f"Cycle {cycle}: slow firstFrame ({elapsed:.2f}s > 4.0s)")
            if not any(s["transport"] == "udp" for s in stats):
                failures.append(f"Cycle {cycle}: did not negotiate UDP")
            if "FATAL EXCEPTION" in log_text:
                failures.append(f"Cycle {cycle}: Android FATAL EXCEPTION")
            connect_times.append(round(elapsed, 2))
            adb_cmd(["shell", "am", "force-stop", ANDROID_PKG])
            time.sleep(1.0)
    finally:
        stop_win_motion()
        stop_process(host_proc)

    return ScenarioResult(
        name="android_back_to_back_reconnects",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=f"cycles=3 connect_s={connect_times}",
        metrics={"connect_times_s": connect_times},
        failures=failures,
    )


def run_mac_to_android(out_dir: Path) -> ScenarioResult:
    ok_dev, dev_desc = check_android_connected()
    if not ok_dev:
        return ScenarioResult(name="mac_to_android", status="SKIP", summary=dev_desc)
    t0 = time.monotonic()
    failures: list[str] = []
    log_text = ""
    elapsed = 0.0
    try:
        pairing_code, _ = start_mac_mock_host(MAC_TEST_PORT)
        launch_android_viewer(MAC_IP, MAC_TEST_PORT, pairing_code=pairing_code, fps=60, codec="h264")
        ok_first, elapsed, _ = wait_android_first_frame(timeout_s=12.0)
        if not ok_first:
            failures.append("Mac -> Android did not decode firstFrame within 12s")
        for _ in range(3):
            adb_cmd(["shell", "input", "swipe", "240", "1180", "840", "1180", "150"])
            time.sleep(0.4)
        time.sleep(5.0)
        log_text = pull_android_logcat()
        (out_dir / "android_mac_host.log").write_text(log_text, encoding="utf-8", errors="replace")
        adb_cmd(["shell", "am", "force-stop", ANDROID_PKG])
    finally:
        stop_mac_mock_host(MAC_TEST_PORT, out_dir / "mac_host_android.log")

    stats = parse_oyna_stats(log_text)
    active = [s for s in stats if s["vkbps"] > 0 or s["arr"] > 0]
    med_arr = statistics.median([s["arr"] for s in active]) if active else 0
    max_akbps = max([s["akbps"] for s in stats], default=0)
    transports = sorted({s["transport"] for s in active})

    if not active:
        failures.append("No active OynaStats recorded from Mac host")
    if "udp" not in transports:
        failures.append(f"Expected UDP from Mac host, got {transports}")
    if "FATAL EXCEPTION" in log_text:
        failures.append("Android FATAL EXCEPTION")

    return ScenarioResult(
        name="mac_to_android",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=f"connect_s={elapsed:.2f} arr_med={med_arr:.0f}fps akbps_max={max_akbps} transport={','.join(transports)}",
        metrics={"connect_s": round(elapsed, 2), "median_arr_fps": med_arr, "max_audio_kbps": max_akbps, "transports": transports},
        failures=failures,
    )


def validate_probe_metrics(
    name: str,
    probe_rc: int,
    probe_out: str,
    failures: list[str],
    extra_metrics: Optional[dict] = None,
) -> tuple[dict, str]:
    parsed = parse_probe_json(probe_out)
    if probe_rc != 0:
        failures.append(f"probe exited with code {probe_rc}")
    if parsed is None:
        failures.append(f"probe did not emit JSON_RESULT (tail: {probe_out.strip()[-180:]})")
        return extra_metrics or {}, "probe missing JSON_RESULT"

    transport = str(parsed.get("transport", ""))
    fps = float(parsed.get("fps", 0.0))
    audio_frames = int(parsed.get("audio_frames", 0))
    rtt_ms = float(parsed.get("rtt_ms", 0.0))
    frames = int(parsed.get("frames", 0))
    if "udp" not in transport.lower():
        failures.append(f"Expected UDP transport, got {transport!r}")
    if fps < 45.0 or frames <= 0:
        failures.append(f"Probe FPS too low: {fps:.1f} (frames={frames})")
    if audio_frames <= 0:
        failures.append("No audio frames received by probe (audio_frames == 0)")
    if rtt_ms > 50.0:
        failures.append(f"High RTT on LAN: {rtt_ms:.1f}ms (> 50ms)")

    merged = {**parsed, **(extra_metrics or {})}
    extra_str = ""
    if extra_metrics and "abr_decreases" in extra_metrics:
        extra_str = (
            f" abr_dec={extra_metrics['abr_decreases']}"
            f" rt={extra_metrics['host_retransmits']}"
        )
    summary = (
        f"connect_ms={parsed.get('connect_ms', 0)} transport={transport} "
        f"fps={fps:.1f} frames={frames} audio={audio_frames} rtt={rtt_ms:.1f}ms "
        f"input={parsed.get('input_sent', 0)}{extra_str}"
    )
    return merged, summary


def run_win_to_win(win_ip: str, win_port: int, out_dir: Path) -> ScenarioResult:
    t0 = time.monotonic()
    failures: list[str] = []
    win_log_path = out_dir / "win_host_win_to_win.log"
    key_path = out_dir / "win_to_win_rig.key"
    dev_dir = out_dir / "win_to_win_device"
    probe_exe = ROOT / "target" / "release" / "examples" / "probe.exe"
    host_proc: Optional[subprocess.Popen[str]] = None
    tone_proc: Optional[subprocess.Popen[str]] = None
    probe_out = ""
    probe_rc = -1

    try:
        if not probe_exe.exists():
            raise FileNotFoundError(f"Missing release probe binary: {probe_exe}")
        host_proc, _ = start_win_host(win_port, win_log_path, key_path, dev_dir)
        start_win_motion()
        tone_proc = start_win_tone()
        time.sleep(0.6)

        res = subprocess.run(
            [
                str(probe_exe),
                "--address",
                f"{win_ip}:{win_port}",
                "--udp",
                "--audio",
                "--codec",
                "h264",
                "--width",
                "1920",
                "--height",
                "1080",
                "--fps",
                "60",
                "--pinned-file",
                str(key_path),
                "--send-input",
                "--json",
                "--seconds",
                "7",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=30,
        )
        probe_rc = res.returncode
        probe_out = res.stdout or ""
        (out_dir / "probe_win_to_win.log").write_text(probe_out, encoding="utf-8", errors="replace")
    finally:
        stop_process(tone_proc)
        stop_win_motion()
        stop_process(host_proc)

    win_log = win_log_path.read_text(encoding="utf-8", errors="replace") if win_log_path.exists() else ""
    host_metrics = check_win_host_log(win_log, failures, check_input=True)
    metrics, summary = validate_probe_metrics("win_to_win", probe_rc, probe_out, failures, host_metrics)
    return ScenarioResult(
        name="win_to_win",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=summary,
        metrics=metrics,
        failures=failures,
    )


def run_mac_to_win(out_dir: Path) -> ScenarioResult:
    t0 = time.monotonic()
    failures: list[str] = []
    probe_exe = ROOT / "target" / "release" / "examples" / "probe.exe"
    key_path = out_dir / "mac_to_win_rig.key"
    probe_out = ""
    probe_rc = -1

    try:
        if not probe_exe.exists():
            raise FileNotFoundError(f"Missing release probe binary: {probe_exe}")
        pairing_code, _ = start_mac_mock_host(MAC_TEST_PORT)
        key_path.write_text(pairing_code + "\n", encoding="utf-8")

        res = subprocess.run(
            [
                str(probe_exe),
                "--address",
                f"{MAC_IP}:{MAC_TEST_PORT}",
                "--udp",
                "--audio",
                "--codec",
                "h264",
                "--width",
                "1280",
                "--height",
                "720",
                "--fps",
                "60",
                "--pinned-file",
                str(key_path),
                "--send-input",
                "--json",
                "--seconds",
                "7",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=30,
        )
        probe_rc = res.returncode
        probe_out = res.stdout or ""
        (out_dir / "probe_mac_to_win.log").write_text(probe_out, encoding="utf-8", errors="replace")
    finally:
        stop_mac_mock_host(MAC_TEST_PORT, out_dir / "mac_host_mac_to_win.log")

    metrics, summary = validate_probe_metrics("mac_to_win", probe_rc, probe_out, failures)
    return ScenarioResult(
        name="mac_to_win",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=summary,
        metrics=metrics,
        failures=failures,
    )


def run_win_to_mac(win_ip: str, win_port: int, out_dir: Path) -> ScenarioResult:
    t0 = time.monotonic()
    failures: list[str] = []
    win_log_path = out_dir / "win_host_win_to_mac.log"
    key_path = out_dir / "win_to_mac_rig.key"
    dev_dir = out_dir / "win_to_mac_device"
    remote_key = "/tmp/rig-win-to-mac.key"
    host_proc: Optional[subprocess.Popen[str]] = None
    tone_proc: Optional[subprocess.Popen[str]] = None
    probe_out = ""
    probe_rc = -1

    try:
        host_proc, _ = start_win_host(win_port, win_log_path, key_path, dev_dir)
        start_win_motion()
        tone_proc = start_win_tone()
        time.sleep(0.6)

        subprocess.run(
            ["scp", "-q", str(key_path), f"{SSH_TARGET}:{remote_key}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            check=True,
        )
        cmd = (
            f"~/projects/rust/oyna/target/release/examples/probe "
            f"--address {win_ip}:{win_port} --udp --audio --codec h264 "
            f"--width 1920 --height 1080 --fps 60 --pinned-file {remote_key} "
            f"--send-input --json --seconds 7 2>&1"
        )
        res = ssh_mac(cmd, timeout=35)
        probe_rc = res.returncode
        probe_out = res.stdout or ""
        (out_dir / "probe_win_to_mac.log").write_text(probe_out, encoding="utf-8", errors="replace")
    finally:
        stop_process(tone_proc)
        stop_win_motion()
        stop_process(host_proc)

    win_log = win_log_path.read_text(encoding="utf-8", errors="replace") if win_log_path.exists() else ""
    host_metrics = check_win_host_log(win_log, failures, check_input=True)
    metrics, summary = validate_probe_metrics("win_to_mac", probe_rc, probe_out, failures, host_metrics)
    return ScenarioResult(
        name="win_to_mac",
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=summary,
        metrics=metrics,
        failures=failures,
    )


def run_ios_target(
    name: str,
    udid: str,
    device_label: str,
    host_ip: str,
    host_port: int,
    out_dir: Path,
    host_kind: str,  # "windows" | "mac"
    codec: str,
) -> ScenarioResult:
    t0 = time.monotonic()
    unlocked, lock_desc = check_ios_unlocked(udid)
    if not unlocked:
        return ScenarioResult(
            name=name,
            status="SKIP",
            summary=f"{device_label} skipped: {lock_desc}",
        )

    failures: list[str] = []
    host_proc: Optional[subprocess.Popen[str]] = None
    tone_proc: Optional[subprocess.Popen[str]] = None
    win_log_path = out_dir / f"win_host_{name}.log"
    key_path = out_dir / f"{name}_rig.key"
    dev_dir = out_dir / f"{name}_device"
    metrics_remote = f"/tmp/rig-e2e-{name}.json"
    debug_remote = f"/tmp/rig-e2e-{name}-debug.log"
    debug_pre_remote = f"/tmp/rig-e2e-{name}-debug-pre.log"
    metrics_local = out_dir / f"{name}_metrics.json"
    debug_local = out_dir / f"{name}_debug.log"
    metrics: dict = {}

    try:
        remote_key = ""
        if host_kind == "windows":
            host_proc, _ = start_win_host(host_port, win_log_path, key_path, dev_dir)
            start_win_motion()
            tone_proc = start_win_tone()
            remote_key = f"/tmp/rig-e2e-{name}.key"
            subprocess.run(
                ["scp", "-q", str(key_path), f"{SSH_TARGET}:{remote_key}"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                check=True,
            )
        else:
            _, remote_key = start_mac_mock_host(host_port)

        copy_key = ssh_mac(
            f"xcrun devicectl device copy to --device {udid} --source {remote_key} "
            f"--destination Documents/pairing.key --domain-type appDataContainer --domain-identifier {IOS_BUNDLE_ID}",
            timeout=20,
        )
        if copy_key.returncode != 0:
            failures.append(f"Could not push pairing.key to {device_label}: {(copy_key.stderr or copy_key.stdout).strip()[:160]}")

        # Overwrite stream-metrics.json with an empty sentinel and snapshot debug log line count so stale runs cannot pass.
        ssh_mac(
            f"rm -f {metrics_remote} {debug_remote} {debug_pre_remote} && "
            f"echo '{{}}' > /tmp/rig-empty.json && "
            f"xcrun devicectl device copy to --device {udid} --source /tmp/rig-empty.json "
            f"--destination Documents/stream-metrics.json --domain-type appDataContainer --domain-identifier {IOS_BUNDLE_ID} >/dev/null 2>&1 || true; "
            f"xcrun devicectl device copy from --device {udid} --source Documents/oyna-debug.log --destination {debug_pre_remote} "
            f"--domain-type appDataContainer --domain-identifier {IOS_BUNDLE_ID} >/dev/null 2>&1 || true",
            timeout=20,
        )
        pre_lines = 0
        wc_res = ssh_mac(f"wc -l < {debug_pre_remote} 2>/dev/null || echo 0", timeout=5)
        try:
            pre_lines = int((wc_res.stdout or "0").strip())
        except ValueError:
            pre_lines = 0

        launch_cmd = (
            f"xcrun devicectl device process launch --device {udid} --terminate-existing {IOS_BUNDLE_ID} "
            f"-- --host {host_ip} --port {host_port} --codec {codec} --udp --diagnostics --skip-onboarding --autoconnect --pairing-document pairing.key"
        )
        launch_res = ssh_mac(launch_cmd, timeout=25)
        if launch_res.returncode != 0:
            failures.append(f"devicectl launch failed: {(launch_res.stderr or launch_res.stdout).strip()[:200]}")
        else:
            time.sleep(9.0)
            ssh_mac(
                f"xcrun devicectl device copy from --device {udid} --source Documents/oyna-debug.log --destination {debug_remote} "
                f"--domain-type appDataContainer --domain-identifier {IOS_BUNDLE_ID} 2>/dev/null || true",
                timeout=15,
            )
            subprocess.run(["scp", "-q", f"{SSH_TARGET}:{debug_remote}", str(debug_local)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            new_debug = ""
            if debug_local.exists():
                lines = debug_local.read_text(encoding="utf-8", errors="replace").splitlines()
                new_debug = "\n".join(lines[pre_lines:])
                if f"connect start host={host_ip} port={host_port}" not in new_debug:
                    failures.append(f"{device_label} debug log missing launch for {host_ip}:{host_port}")
                if "authentication permanent=true" in new_debug and "first picture" not in new_debug:
                    failures.append(f"{device_label} failed authentication before video")

            copy_cmd = (
                f"xcrun devicectl device copy from --device {udid} "
                f"--source Documents/stream-metrics.json --destination {metrics_remote} "
                f"--domain-type appDataContainer --domain-identifier {IOS_BUNDLE_ID}"
            )
            copy_res = ssh_mac(copy_cmd, timeout=20)
            if copy_res.returncode != 0:
                failures.append(f"Failed to pull stream-metrics.json: {(copy_res.stderr or copy_res.stdout).strip()[:200]}")
            else:
                scp_res = subprocess.run(
                    ["scp", "-q", f"{SSH_TARGET}:{metrics_remote}", str(metrics_local)],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    text=True,
                )
                if scp_res.returncode == 0 and metrics_local.exists():
                    metrics = json.loads(metrics_local.read_text(encoding="utf-8"))
                    if not metrics or "frameCount" not in metrics:
                        failures.append(f"No fresh stream-metrics.json written on {device_label} (sentinel unchanged)")
                    else:
                        transport = str(metrics.get("transport", ""))
                        bytes_rx = int(metrics.get("receivedBytes", 0))
                        frames_rx = int(metrics.get("frameCount", 0))
                        resets = int(metrics.get("decoderResets", 0))
                        rtt = float(metrics.get("rttMilliseconds", 0.0))
                        if "UDP" not in transport.upper():
                            failures.append(f"Expected UDP transport, got {transport!r}")
                        if bytes_rx < 50_000 or frames_rx <= 0:
                            failures.append(f"Insufficient stream data on {device_label}: rx={bytes_rx} frames={frames_rx}")
                        if resets > 0:
                            failures.append(f"Decoder resets detected: {resets}")
                        if rtt > 80.0:
                            failures.append(f"High RTT on LAN: {rtt:.1f}ms")
                else:
                    failures.append("Could not copy metrics JSON from Mac Mini")
    finally:
        if host_kind == "windows":
            stop_process(tone_proc)
            stop_win_motion()
            stop_process(host_proc)
        else:
            stop_mac_mock_host(host_port, out_dir / f"mac_host_{name}.log")

    return ScenarioResult(
        name=name,
        status="PASS" if not failures else "FAIL",
        duration_s=round(time.monotonic() - t0, 2),
        summary=(
            f"transport={metrics.get('transport', '?')} frames={metrics.get('frameCount', 0)} fps={metrics.get('fps', 0)} rx={metrics.get('receivedBytes', 0)} "
            f"rtt={metrics.get('rttMilliseconds', 0):.1f}ms resets={metrics.get('decoderResets', 0)}"
            if metrics
            else (failures[0] if failures else "no metrics")
        ),
        metrics=metrics,
        failures=failures,
    )


def main() -> int:
    parser = argparse.ArgumentParser(description="Oyna cross-platform live hardware E2E harness")
    parser.add_argument("--scenarios", nargs="*", help="Subset of scenario names to run")
    parser.add_argument("--skip-ios", action="store_true", help="Skip iPad/iPhone scenarios")
    parser.add_argument("--win-host-port", type=int, default=0, help="Port for temporary Windows host")
    args = parser.parse_args()

    required = {"OYNA_MAC_HOST": MAC_IP, "OYNA_ANDROID_SERIAL": ANDROID_SERIAL}
    if not args.skip_ios:
        required.update({"OYNA_IPAD_UDID": IPAD_UDID, "OYNA_IPHONE_UDID": IPHONE_UDID})
    missing = [name for name, value in required.items() if not value]
    if missing:
        print(f"Set {', '.join(missing)} first (see scripts/RIG.md).", file=sys.stderr)
        return 2

    win_ip = detect_win_lan_ip()
    win_port = args.win_host_port or free_port()
    stamp = datetime.datetime.now().strftime("%Y%m%d-%H%M%S")
    out_dir = ROOT / "rig" / "e2e-reports" / stamp
    out_dir.mkdir(parents=True, exist_ok=True)

    print(f"=== Oyna Live Multi-Platform E2E Suite ({stamp}) ===")
    print(f"Windows LAN IP: {win_ip}:{win_port} | Mac Mini: {MAC_IP}:{MAC_TEST_PORT} | Reports: {out_dir}")

    results: list[ScenarioResult] = []
    wanted = set(args.scenarios) if args.scenarios else None

    def should_run(name: str) -> bool:
        return wanted is None or name in wanted

    if should_run("win_to_android_motion_audio_input"):
        results.append(run_win_to_android_motion_audio_input(win_ip, win_port, out_dir))
    if should_run("win_to_android_idle_no_false_banner"):
        results.append(run_win_to_android_idle(win_ip, win_port, out_dir))
    if should_run("android_back_to_back_reconnects"):
        results.append(run_android_back_to_back(win_ip, win_port, out_dir))
    if should_run("mac_to_android"):
        results.append(run_mac_to_android(out_dir))
    if should_run("win_to_win"):
        results.append(run_win_to_win(win_ip, win_port, out_dir))
    if should_run("mac_to_win"):
        results.append(run_mac_to_win(out_dir))
    if should_run("win_to_mac"):
        results.append(run_win_to_mac(win_ip, win_port, out_dir))
    if not args.skip_ios:
        if should_run("win_to_ipad"):
            results.append(run_ios_target("win_to_ipad", IPAD_UDID, "iPad Air M3", win_ip, win_port, out_dir, "windows", "hevc"))
        if should_run("mac_to_ipad"):
            results.append(run_ios_target("mac_to_ipad", IPAD_UDID, "iPad Air M3", MAC_IP, MAC_TEST_PORT, out_dir, "mac", "h264"))
        if should_run("win_to_iphone"):
            results.append(run_ios_target("win_to_iphone", IPHONE_UDID, "iPhone 15 Pro Max", win_ip, win_port, out_dir, "windows", "hevc"))
        if should_run("mac_to_iphone"):
            results.append(run_ios_target("mac_to_iphone", IPHONE_UDID, "iPhone 15 Pro Max", MAC_IP, MAC_TEST_PORT, out_dir, "mac", "h264"))

    print("\n=== SUMMARY ===")
    for r in results:
        print(f"[{r.status:4}] {r.name:36} ({r.duration_s:5.1f}s) | {r.summary}")
        for fail in r.failures:
            print(f"       -> {fail}")

    summary_path = out_dir / "summary.json"
    summary_path.write_text(json.dumps([asdict(r) for r in results], indent=2), encoding="utf-8")
    print(f"\nReport saved: {summary_path}")

    has_fail = any(r.status == "FAIL" for r in results)
    return 1 if has_fail else 0


if __name__ == "__main__":
    sys.exit(main())
