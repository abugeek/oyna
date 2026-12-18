#!/usr/bin/env python3
"""Send OYN1 relative-mouse packets from a remote machine to a Windows host.

This is a small, dependency-free probe for the action-4 pointer-lock path. It
does not receive media (UDP media is advertised so TCP stays free for input).
Run it from a non-loopback machine; the Windows host deliberately suppresses
relative injection for local clients.

Example:
    python scripts/remote-relative-probe.py <WIN_HOST> 5901

Expected on the host (with --log-input):
    input: mouse peer=<THIS_MACHINE> x=40 y=25 ... action=4
    input: mouse peer=<THIS_MACHINE> x=65521 y=65526 ... action=4
and the host cursor should end up +25,+15 pixels from where it started.
"""
from __future__ import annotations

import argparse
import socket
import struct
import sys
import time

MAGIC = b"OYN1"
TYPE_HELLO = 1
TYPE_ACK = 2
TYPE_MOUSE = 4
HELLO_FLAG_UDP = 0x02
HELLO_VERSION = 1
CODEC_HEVC = 2


def packet(kind: int, payload: bytes, flags: int = 0) -> bytes:
    return (
        MAGIC
        + bytes([kind, flags])
        + struct.pack(">H", 0)
        + struct.pack(">I", 0)
        + struct.pack(">I", len(payload))
        + payload
    )


def hello(udp_port: int, udp_session: int) -> bytes:
    # version, codec, flags, width, height, fps, bitrate kbps, quality, then
    # the UDP media advertisement. The probe never binds the UDP socket; this
    # only keeps TCP video from back-pressuring the input stream.
    payload = (
        struct.pack(
            ">HBBHHHIB",
            HELLO_VERSION,
            CODEC_HEVC,
            HELLO_FLAG_UDP,
            1280,
            720,
            30,
            2000,
            72,
        )
        + struct.pack(">HI", udp_port & 0xFFFF, udp_session & 0xFFFFFFFF)
    )
    return packet(TYPE_HELLO, payload)


def mouse(dx: int, dy: int, buttons: int = 0, action: int = 4) -> bytes:
    # 12-byte OYN1 mouse payload: x, y, buttons, action, two reserved bytes,
    # scroll_x, scroll_y. Action 4 reinterprets x/y as signed deltas.
    payload = (
        struct.pack(">HHBB", dx & 0xFFFF, dy & 0xFFFF, buttons & 0xFF, action & 0xFF)
        + b"\x00\x00"
        + struct.pack(">hh", 0, 0)
    )
    return packet(TYPE_MOUSE, payload)


def recv_exact(sock: socket.socket, count: int) -> bytes:
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise RuntimeError("host closed the connection")
        data.extend(chunk)
    return bytes(data)


def read_packet(sock: socket.socket) -> tuple[int, bytes]:
    header = recv_exact(sock, 16)
    if header[0:4] != MAGIC:
        raise RuntimeError(f"bad magic: {header[0:4]!r}")
    kind = header[4]
    length = struct.unpack(">I", header[12:16])[0]
    return kind, recv_exact(sock, length) if length else b""


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", help="Windows host IP or name")
    parser.add_argument("port", nargs="?", type=int, default=5901)
    parser.add_argument("--udp-port", type=int, default=5999)
    parser.add_argument("--udp-session", type=lambda value: int(value, 0), default=0x0A0B0C0D)
    parser.add_argument("--hold", type=float, default=1.5, help="seconds to keep TCP open")
    args = parser.parse_args()

    sock = socket.create_connection((args.host, args.port), timeout=5)
    sock.settimeout(5)
    try:
        sock.sendall(hello(args.udp_port, args.udp_session))
        kind, payload = read_packet(sock)
        if kind != TYPE_ACK:
            print(f"unexpected reply kind={kind} payload={payload.hex()}", file=sys.stderr)
            return 1
        if not payload or payload[0] != 0:
            print(f"host rejected hello: {payload.hex()}", file=sys.stderr)
            return 1
        codec = "HEVC" if payload[1] == CODEC_HEVC else f"codec={payload[1]}"
        width, height, fps = struct.unpack(">HHH", payload[2:8])
        transport = "UDP" if len(payload) > 20 and payload[20] != 0 else "TCP"
        print(f"connected {width}x{height}@{fps} {codec} {transport}")
        time.sleep(0.8)  # let the host finish starting capture
        sock.sendall(mouse(40, 25))
        time.sleep(0.35)
        sock.sendall(mouse(-15, -10))
        time.sleep(args.hold)
        print("sent relative deltas: (40,25), (-15,-10); net (25,15)")
        try:
            sock.shutdown(socket.SHUT_WR)
        except OSError:
            pass
        return 0
    finally:
        sock.close()


if __name__ == "__main__":
    raise SystemExit(main())
