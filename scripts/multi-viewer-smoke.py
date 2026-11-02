#!/usr/bin/env python3
"""Smoke test for the Windows host's multi-viewer, view-only and consent paths.

Starts nothing itself: run the host first, e.g.

    oyna-win-host --port 5901 --max-viewers 2 \
        --allow-plaintext-loopback --bind 127.0.0.1
    python scripts/multi-viewer-smoke.py cap
    oyna-win-host --port 5901 --view-only \
        --allow-plaintext-loopback --bind 127.0.0.1
    python scripts/multi-viewer-smoke.py viewonly
    oyna-win-host --port 5901 --require-consent \
        --allow-plaintext-loopback --bind 127.0.0.1
    python scripts/multi-viewer-smoke.py consent

Windows only. `viewonly` and `consent` move the real mouse cursor briefly.
Uses the test-only plaintext loopback path (plan 13 SEC2): pass
`--allow-plaintext-loopback --bind 127.0.0.1` and no identity flags. A host
with default flags serves TLS only.
"""
from __future__ import annotations

import argparse
import ctypes
import socket
import struct
import sys
import threading
import time
from ctypes import wintypes

MAGIC = b"OYN1"
TYPE_HELLO, TYPE_ACK, TYPE_VIDEO, TYPE_MOUSE = 1, 2, 3, 4
ACK_OK, ACK_BUSY = 0, 1


def packet(kind: int, payload: bytes) -> bytes:
    return MAGIC + bytes([kind, 0]) + struct.pack(">HII", 0, 0, len(payload)) + payload


def recv_exact(sock: socket.socket, count: int) -> bytes:
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError("connection closed")
        data.extend(chunk)
    return bytes(data)


def read_packet(sock: socket.socket) -> tuple[int, bytes]:
    header = recv_exact(sock, 16)
    if header[:4] != MAGIC:
        raise ValueError("bad magic")
    length = struct.unpack(">I", header[12:16])[0]
    return header[4], recv_exact(sock, length)


class Viewer:
    """One OYN1 TCP viewer: H.264, 1280x720, 30 fps."""

    def __init__(self, host: str, port: int, name: str) -> None:
        self.name = name
        self.sock = socket.create_connection((host, port), timeout=40)
        hello = struct.pack(">HBBHHHIB", 1, 1, 0, 1280, 720, 30, 8_000, 0)
        self.sock.sendall(packet(TYPE_HELLO, hello))
        self.status = -1
        self.video = 0
        self.error = ""
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._run, daemon=True)

    def start(self) -> None:
        self._thread.start()

    def _run(self) -> None:
        try:
            while not self._stop.is_set():
                kind, payload = read_packet(self.sock)
                if kind == TYPE_ACK:
                    self.status = payload[0]
                    if self.status != ACK_OK:
                        return
                elif kind == TYPE_VIDEO:
                    self.video += 1
        except (EOFError, OSError, ValueError) as error:
            self.error = str(error)

    def wait_ack(self, seconds: float) -> int:
        end = time.time() + seconds
        while time.time() < end and self.status == -1:
            time.sleep(0.05)
        return self.status

    def move_mouse(self, x: int, y: int) -> None:
        payload = struct.pack(">HHBBHhh", x, y, 0, 0, 0, 0, 0)
        self.sock.sendall(packet(TYPE_MOUSE, payload))

    def close(self) -> None:
        self._stop.set()
        self.sock.close()


def cursor() -> tuple[int, int]:
    point = wintypes.POINT()
    ctypes.windll.user32.GetCursorPos(ctypes.byref(point))
    return point.x, point.y


def check(label: str, ok: bool, detail: str = "") -> bool:
    print(f"[{'PASS' if ok else 'FAIL'}] {label} {detail}".rstrip())
    return ok


def test_cap(host: str, port: int, cap: int) -> bool:
    viewers = [Viewer(host, port, f"v{i}") for i in range(cap)]
    for viewer in viewers:
        viewer.start()
    ok = all(
        check(f"{v.name} accepted", v.wait_ack(15) == ACK_OK, f"status={v.status}")
        for v in viewers
    )
    time.sleep(4)
    ok &= all(
        check(f"{v.name} receives video", v.video > 10, f"packets={v.video}") for v in viewers
    )
    extra = Viewer(host, port, "extra")
    extra.start()
    ok &= check("viewer over the cap gets busy", extra.wait_ack(10) == ACK_BUSY)
    extra.close()
    viewers[0].close()
    time.sleep(2)
    again = Viewer(host, port, "again")
    again.start()
    ok &= check("slot frees after a viewer leaves", again.wait_ack(15) == ACK_OK)
    time.sleep(2)
    survivor = viewers[-1]
    time.sleep(2)
    if survivor is not viewers[0]:
        ok &= check("remaining viewer still streams", survivor.video > 10, f"packets={survivor.video}")
    for viewer in viewers[1:] + [again]:
        viewer.close()
    return ok


def test_input(host: str, port: int, expect_moves: bool) -> bool:
    viewer = Viewer(host, port, "input")
    viewer.start()
    ok = check("viewer accepted", viewer.wait_ack(35) == ACK_OK, f"status={viewer.status}")
    if not ok:
        return False
    time.sleep(2)
    before = cursor()
    target = (before[0] + 200, before[1] + 120)
    viewer.move_mouse(*target)
    time.sleep(1)
    after = cursor()
    moved = abs(after[0] - before[0]) > 50 or abs(after[1] - before[1]) > 50
    ok &= check(
        "mouse input " + ("applied" if expect_moves else "blocked"),
        moved == expect_moves,
        f"before={before} after={after}",
    )
    viewer.close()
    return ok


# --- consent dialog automation -------------------------------------------------

user32 = ctypes.windll.user32
BM_CLICK = 0x00F5
WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)


def _title(hwnd: int) -> str:
    buf = ctypes.create_unicode_buffer(256)
    user32.GetWindowTextW(hwnd, buf, 256)
    return buf.value


def click_dialog(label: str, timeout: float = 10.0) -> bool:
    """Clicks the button whose text contains `label` in the consent dialog."""
    end = time.time() + timeout
    while time.time() < end:
        found: list[int] = []

        def top(hwnd: int, _: int) -> bool:
            if _title(hwnd).startswith("Oyna connection request"):
                found.append(hwnd)
            return True

        user32.EnumWindows(WNDENUMPROC(top), 0)
        for dialog in found:
            buttons: list[int] = []

            def child(hwnd: int, _: int) -> bool:
                if label.lower() in _title(hwnd).replace("&", "").lower():
                    buttons.append(hwnd)
                return True

            user32.EnumChildWindows(dialog, WNDENUMPROC(child), 0)
            if buttons:
                user32.PostMessageW(buttons[0], BM_CLICK, 0, 0)
                return True
        time.sleep(0.2)
    return False


def test_consent(host: str, port: int) -> bool:
    ok = True
    for answer, expected, moves in (("Yes", ACK_OK, True), ("No", ACK_OK, False), ("Cancel", ACK_BUSY, None)):
        viewer = Viewer(host, port, answer)
        viewer.start()
        clicked = click_dialog(answer)
        ok &= check(f"consent dialog appeared, clicked {answer}", clicked)
        status = viewer.wait_ack(15)
        ok &= check(f"{answer}: ack status", status == expected, f"status={status}")
        if moves is not None and status == ACK_OK:
            time.sleep(2)
            before = cursor()
            viewer.move_mouse(before[0] + 200, before[1] + 120)
            time.sleep(1)
            after = cursor()
            moved = abs(after[0] - before[0]) > 50 or abs(after[1] - before[1]) > 50
            ok &= check(
                f"{answer}: input " + ("applied" if moves else "blocked"),
                moved == moves,
                f"before={before} after={after}",
            )
        viewer.close()
        time.sleep(2)
    return ok


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("mode", choices=["cap", "viewonly", "control", "consent"])
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=5901)
    parser.add_argument("--cap", type=int, default=2, help="host's --max-viewers for `cap`")
    args = parser.parse_args()
    if args.mode == "cap":
        ok = test_cap(args.host, args.port, args.cap)
    elif args.mode == "viewonly":
        ok = test_input(args.host, args.port, expect_moves=False)
    elif args.mode == "control":
        ok = test_input(args.host, args.port, expect_moves=True)
    else:
        ok = test_consent(args.host, args.port)
    print("OK" if ok else "FAILED")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
