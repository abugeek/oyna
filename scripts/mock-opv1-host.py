#!/usr/bin/env python3
"""Replay an Annex-B test stream as an OPV1 host for mobile-client tests.

Generate the clip with the macOS host (no Screen Recording permission needed):
  macos-host/.build/release/orchardpane-host --encodetest --seconds 3 \
    --fps 30 --out /tmp/opv-test.h264
Then run this on the machine the phone/emulator can reach:

The stream file is the macos-host encodetest format:
  [u32 length][u8 keyframe][annex-b access unit]
"""

import argparse
import socket
import struct
import threading
import time
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("stream", nargs="?", default="/tmp/opv-test.h264")
parser.add_argument("port", nargs="?", type=int, default=5901)
parser.add_argument("--codec", choices=["h264", "hevc"])
parser.add_argument("--width", type=int, default=1280)
parser.add_argument("--height", type=int, default=720)
parser.add_argument("--fps", type=int, default=30)
parser.add_argument("--fragment-size", type=int, default=0)
parser.add_argument("--disconnect-once-after", type=int, default=0)
parser.add_argument("--stall-once-after", type=int, default=0)
parser.add_argument("--corrupt-once-at", type=int, default=0)
args = parser.parse_args()
STREAM, PORT, FPS = args.stream, args.port, args.fps
CODEC = (
    2 if args.codec == "hevc" or (args.codec is None and STREAM.endswith((".h265", ".hevc"))) else 1
)
MAGIC = b"OPV1"
fault_lock = threading.Lock()
fault_claimed = False


def log(line: str) -> None:
    print(line, flush=True)


def packet(kind: int, payload: bytes, flags: int = 0) -> bytes:
    return (
        MAGIC
        + bytes([kind, flags])
        + struct.pack(">H", 0)
        + struct.pack(">I", 0)
        + struct.pack(">I", len(payload))
        + payload
    )


def recv_exact(sock: socket.socket, count: int) -> bytes:
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError
        data.extend(chunk)
    return bytes(data)


def load_frames(path: str | Path) -> list[tuple[bool, bytes]]:
    data = Path(path).read_bytes()
    frames: list[tuple[bool, bytes]] = []
    offset = 0
    while offset + 5 <= len(data):
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        keyframe = data[offset + 4] != 0
        start = offset + 5
        payload_length = length - 1  # length includes the keyframe byte
        end = start + payload_length
        if payload_length <= 0 or end > len(data):
            break
        if not frames and not keyframe:
            raise ValueError("test clip must start at a keyframe")
        frames.append((keyframe, data[start:end]))
        offset = end
    if offset != len(data):
        raise ValueError("truncated test clip")
    return frames


def input_loop(sock, write_lock):
    try:
        receive_input(sock, write_lock)
    except (EOFError, OSError):
        return


def receive_input(sock, write_lock):
    while True:
        header = recv_exact(sock, 16)
        if header[0:4] != MAGIC:
            log("BAD MAGIC")
            return
        kind = header[4]
        length = struct.unpack(">I", header[12:16])[0]
        payload = recv_exact(sock, length) if length else b""
        if kind == 4 and len(payload) >= 12:
            x, y, buttons, action = struct.unpack(">HHBB", payload[:6])
            log(f"MOUSE x={x} y={y} buttons={buttons} action={action}")
        elif kind == 5 and len(payload) >= 6:
            down = payload[0] != 0
            keysym = struct.unpack(">I", payload[2:6])[0]
            log(f"KEY down={down} keysym=0x{keysym:04x}")
        elif kind == 6:
            log(f"CONTROL {payload.hex()}")
        elif kind == 7:
            with write_lock:
                sock.sendall(packet(8, payload))
        else:
            log(f"PACKET kind={kind} len={length}")


def main():
    frames = load_frames(STREAM)
    if not frames:
        log("no frames loaded")
        return 1
    log(f"loaded {len(frames)} frames from {STREAM}")
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("0.0.0.0", PORT))
    server.listen(4)
    log(f"listening on {PORT}")
    while True:
        client, address = server.accept()
        threading.Thread(target=serve_client, args=(client, address, frames), daemon=True).start()
    return 0


def serve_client(client, address, frames):
    global fault_claimed
    log(f"client {address}")
    try:
        header = recv_exact(client, 16)
        length = struct.unpack(">I", header[12:16])[0]
        hello = recv_exact(client, length) if length else b""
        log(f"hello kind={header[4]} payload={hello.hex()}")
        if header[:4] != MAGIC or header[4] != 1 or len(hello) < 14:
            log("BAD HELLO")
            return
        requested_codec = hello[2]
        status = 0 if requested_codec == CODEC else 2
        ack = struct.pack(
            ">BBHHHIffB",
            status,
            CODEC,
            args.width,
            args.height,
            FPS,
            0,
            float(args.width),
            float(args.height),
            0,
        )
        client.sendall(packet(2, ack))
        if status:
            log(f"REJECT codec={requested_codec}; retry codec={CODEC}")
            return
        write_lock = threading.Lock()
        threading.Thread(target=input_loop, args=(client, write_lock), daemon=True).start()
        with fault_lock:
            inject_fault = not fault_claimed
            fault_claimed = True
        pts = 0
        sent = 0
        interval = 1.0 / FPS
        deadline = time.monotonic()
        while True:
            for keyframe, data in frames:
                if (
                    inject_fault
                    and args.disconnect_once_after
                    and sent >= args.disconnect_once_after
                ):
                    log("FAULT disconnect")
                    client.shutdown(socket.SHUT_RDWR)
                    return
                if inject_fault and args.stall_once_after and sent >= args.stall_once_after:
                    # Keep control traffic alive: the video watchdog must recover.
                    with write_lock:
                        client.sendall(packet(7, struct.pack(">Q", pts)))
                    time.sleep(1)
                    continue
                if inject_fault and args.corrupt_once_at and sent == args.corrupt_once_at:
                    data = b"malformed access unit"
                    log("FAULT corrupt video")
                payload = struct.pack(">Q", pts) + bytes([1 if keyframe else 0, 0, 0, 0]) + data
                encoded = packet(3, payload, 1 if keyframe else 0)
                chunk_size = args.fragment_size or len(encoded)
                with write_lock:
                    for offset in range(0, len(encoded), chunk_size):
                        client.sendall(encoded[offset : offset + chunk_size])
                sent += 1
                pts += int(1_000_000 / FPS)
                deadline += interval
                delay = deadline - time.monotonic()
                if delay > 0:
                    time.sleep(delay)
            # loop the clip so the mobile client can be observed for longer
    except (EOFError, BrokenPipeError, ConnectionResetError, OSError) as error:
        log(f"client ended: {error}")
    finally:
        client.close()


if __name__ == "__main__":
    raise SystemExit(main())
