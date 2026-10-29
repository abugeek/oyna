#!/usr/bin/env python3
"""Bounded OPV1 live-host audit; records media reception, not rendered playback."""
import argparse
import collections
import datetime
import json
import socket
import struct
import time


def exact(sock, size):
    data = bytearray()
    while len(data) < size:
        chunk = sock.recv(size - len(data))
        if not chunk:
            raise EOFError("peer closed connection")
        data.extend(chunk)
    return bytes(data)


def run(args):
    result = {"utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
              "host": args.host, "codec_requested": args.codec, "seconds": args.seconds,
              "scope": "OPV1 TCP handshake and encoded media reception; no decode or input"}
    counts = collections.Counter()
    arrivals, pts = [], []
    media_bytes = 0
    started = time.monotonic()
    with socket.create_connection((args.host, args.port), timeout=10) as sock:
        sock.settimeout(5)
        hello = struct.pack(">HBBHHHIB", 1, {"h264": 1, "hevc": 2}[args.codec],
                            0, 1920, 1080, 60, 20000, 72)
        sock.sendall(b"OPV1" + bytes([1, 0]) + struct.pack(">HII", 0, 0, len(hello)) + hello)
        while time.monotonic() - started < args.seconds:
            header = exact(sock, 16)
            if header[:4] != b"OPV1":
                raise ValueError("invalid packet magic")
            length = struct.unpack(">I", header[12:])[0]
            if length > 32 * 1024 * 1024:
                raise ValueError("oversized packet")
            payload = exact(sock, length)
            kind = header[4]
            counts[str(kind)] += 1
            if kind == 2:
                status, codec, width, height, fps = struct.unpack(">BBHHH", payload[:8])
                result["ack"] = dict(status=status, codec=codec, width=width, height=height, fps=fps)
                result["handshake_ms"] = round((time.monotonic() - started) * 1000, 2)
                if status:
                    raise ValueError(f"host rejected hello: {status}")
            elif kind == 3:
                if len(payload) < 12:
                    raise ValueError("truncated video prefix")
                arrivals.append(time.monotonic())
                pts.append(struct.unpack(">Q", payload[:8])[0])
                media_bytes += len(payload) - 12
                if payload[8] & 1:
                    counts["keyframes"] += 1
    gaps = [(b-a)*1000 for a, b in zip(arrivals, arrivals[1:])]
    result.update(packet_counts=dict(counts), frames=len(arrivals), media_bytes=media_bytes,
                  elapsed_seconds=round(time.monotonic()-started, 3),
                  pts_regressions=sum(b <= a for a, b in zip(pts, pts[1:])),
                  receive_fps=round((len(arrivals)-1)/(arrivals[-1]-arrivals[0]), 2) if len(arrivals)>1 else 0,
                  gap_p95_ms=round(sorted(gaps)[int((len(gaps)-1)*.95)], 2) if gaps else None,
                  gap_max_ms=round(max(gaps), 2) if gaps else None)
    result["pass"] = bool(result.get("ack", {}).get("status") == 0 and len(arrivals)>30
                          and counts["keyframes"] and not result["pts_regressions"])
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host")
    parser.add_argument("--port", type=int, default=5901)
    parser.add_argument("--codec", choices=["h264", "hevc"], default="hevc")
    parser.add_argument("--seconds", type=int, default=20)
    args = parser.parse_args()
    try:
        report = run(args)
    except (OSError, EOFError, ValueError, struct.error) as error:
        report = {"pass": False, "error": str(error), "host": args.host}
    print(json.dumps(report, indent=2))
    raise SystemExit(0 if report["pass"] else 1)
