#!/usr/bin/env python3
"""Replay an Annex-B test stream as an OPV1 host for mobile-client tests.`n`nGenerate the clip with the macOS host (no Screen Recording permission needed):`n  macos-host/.build/release/orchardpane-host --encodetest --seconds 3 --fps 30 --out /tmp/opv-test.h264`nThen run this on the machine the phone/emulator can reach:

The stream file is the macos-host encodetest format:
  [u32 length][u8 keyframe][annex-b access unit]
"""
import socket
import struct
import sys
import threading
import time

STREAM = sys.argv[1] if len(sys.argv) > 1 else "/tmp/opv-test.h264"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5901
CODEC = int(sys.argv[3]) if len(sys.argv) > 3 else 1  # 1=H.264, 2=HEVC
MAGIC = b"OPV1"
FPS = 30


def log(line):
    print(line, flush=True)


def packet(kind, payload, flags=0):
    return (
        MAGIC
        + bytes([kind, flags])
        + struct.pack(">H", 0)
        + struct.pack(">I", 0)
        + struct.pack(">I", len(payload))
        + payload
    )


def recv_exact(sock, count):
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError
        data.extend(chunk)
    return bytes(data)


def load_frames(path):
    data = open(path, "rb").read()
    frames = []
    offset = 0
    while offset + 5 <= len(data):
        length = struct.unpack(">I", data[offset:offset + 4])[0]
        keyframe = data[offset + 4] != 0
        start = offset + 5
        payload_length = length - 1  # length includes the keyframe byte
        end = start + payload_length
        if payload_length <= 0 or end > len(data):
            break
        frames.append((keyframe, data[start:end]))
        offset = end
    return frames


def input_loop(sock):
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
        log(f"client {address}")
        try:
            header = recv_exact(client, 16)
            length = struct.unpack(">I", header[12:16])[0]
            hello = recv_exact(client, length) if length else b""
            log(f"hello kind={header[4]} payload={hello.hex()}")
            ack = struct.pack(">BBHHHIffB", 0, CODEC, 1280, 720, FPS, 0,
                              1280.0, 720.0, 0)
            client.sendall(packet(2, ack))
            threading.Thread(target=input_loop, args=(client,), daemon=True).start()
            pts = 0
            interval = 1.0 / FPS
            deadline = time.monotonic()
            while True:
                for keyframe, data in frames:
                    payload = (struct.pack(">Q", pts)
                               + bytes([1 if keyframe else 0, 0, 0, 0])
                               + data)
                    client.sendall(packet(3, payload, 1 if keyframe else 0))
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
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

