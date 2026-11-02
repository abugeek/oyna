#!/usr/bin/env python3
"""A small probe for a running Oyna host's plain OYN1 session.

This is a *probe*, not a viewer: it speaks the wire format directly so a host
can be checked without a GUI, and it prints the bytes it saw instead of decoding
them. It connects with a plain hello (no TLS), so it only works against the
test-only loopback path: a mock clip on 127.0.0.1. A host never serves a real
display without TLS (plan 13 SEC2), so no identity flags are involved here:

    oyna-host --encodetest --seconds 2 --fps 30 --out /tmp/oyn-clip.h264
    oyna-host --port 5911 --mock-stream /tmp/oyn-clip.h264 \
        --allow-plaintext-loopback --bind 127.0.0.1
    python3 scripts/oyn1-probe.py --port 5911 --frames 12

What it checks:

* the 16-byte OYN1 header (magic, type, flags, PTS, payload length);
* the hello acknowledgement: status, codec, geometry, transport;
* the capabilities JSON that follows it;
* that video packets arrive, that the first is a keyframe, and that the first
  packet's Annex-B bytes start with a start code, with sizes and PTS;
* ping/pong round trip;
* with `--audio`, control 21 followed by the audio packets it asked for: the
  encoding, sample rate, channels, PTS grid and packet sizes, and (for PCM) a
  peak sample so a silent stream is visible;
* optionally (`--inject`) one pointer move and one key press, which move the
  real cursor and type on the host when it is not `--view-only`.

Exit status is non-zero when the host does not answer with a session, so it is
usable from a rig script.
"""

from __future__ import annotations

import argparse
import json
import socket
import struct
import sys
import time

MAGIC = b"OYN1"
HEADER = 16
TYPE_HELLO = 1
TYPE_ACK = 2
TYPE_VIDEO = 3
TYPE_MOUSE = 4
TYPE_KEY = 5
TYPE_PING = 7
TYPE_PONG = 8
TYPE_CAPABILITIES = 12
TYPE_CONTROL = 6
TYPE_AUDIO = 13
CONTROL_AUDIO = 21
AUDIO_ENCODINGS = {1: "pcm", 2: "opus"}

ACK_STATUS = {0: "ok", 1: "busy", 2: "unsupported", 3: "bad request"}


def log(line: str) -> None:
    print(line, flush=True)


def packet(kind: int, payload: bytes) -> bytes:
    # magic | type | flags | reserved u16 | pts u32 | length u32
    return MAGIC + bytes([kind, 0]) + struct.pack(">H", 0) + struct.pack(">I", 0) + struct.pack(
        ">I", len(payload)
    ) + payload


def recv_exact(sock: socket.socket, count: int) -> bytes:
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError("the host closed the connection")
        data.extend(chunk)
    return bytes(data)


def read_packet(sock: socket.socket) -> tuple[int, bytes]:
    header = recv_exact(sock, HEADER)
    if header[:4] != MAGIC:
        raise ValueError(f"bad magic {header[:4]!r}")
    kind = header[4]
    flags = header[5]
    pts = struct.unpack(">I", header[8:12])[0]
    length = struct.unpack(">I", header[12:16])[0]
    if length > 16 * 1024 * 1024:
        raise ValueError(f"payload length {length} above the OYN1 maximum")
    payload = recv_exact(sock, length) if length else b""
    return kind, payload, flags, pts


def hello(width: int, height: int, fps: int, bitrate: int, codec: int) -> bytes:
    payload = struct.pack(">HBBHHHI", 1, codec, 0, width, height, fps, bitrate) + bytes([0])
    return packet(TYPE_HELLO, payload)


def decode_ack(payload: bytes) -> dict:
    # status | codec | width u16 | height u16 | fps u16 | display_id u32 |
    # point_width f32 | point_height f32 | transport | input_space |
    # udp_source_port u16 | uplink_flags | [session nonce]
    status, codec = payload[0], payload[1]
    width, height, fps, display_id = struct.unpack(">HHHI", payload[2:12])
    point_width, point_height = struct.unpack(">ff", payload[12:20])
    transport = payload[20]
    input_space = payload[21] if len(payload) > 21 else 0
    udp_port = struct.unpack(">H", payload[22:24])[0] if len(payload) >= 24 else 0
    return {
        "status": status,
        "status_name": ACK_STATUS.get(status, f"unknown({status})"),
        "codec": codec,
        "width": width,
        "height": height,
        "fps": fps,
        "display_id": display_id,
        "point_width": point_width,
        "point_height": point_height,
        "transport": transport,
        "input_space": input_space,
        "udp_port": udp_port,
        "bytes": len(payload),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("host", nargs="?", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=5901)
    parser.add_argument("--width", type=int, default=1280)
    parser.add_argument("--height", type=int, default=720)
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--bitrate", type=int, default=4000, help="kbps")
    parser.add_argument("--codec", choices=["h264", "hevc"], default="h264")
    parser.add_argument("--frames", type=int, default=10, help="video packets to read")
    parser.add_argument("--seconds", type=float, default=15.0, help="overall timeout")
    parser.add_argument("--inject", action="store_true", help="send one pointer move and one key")
    parser.add_argument("--audio", choices=["pcm", "opus"], default=None,
                        help="negotiate audio and read audio packets")
    parser.add_argument("--audio-frames", type=int, default=10, help="audio packets to read")
    args = parser.parse_args()

    codec = 1 if args.codec == "h264" else 2
    started = time.monotonic()
    deadline = started + args.seconds

    sock = socket.create_connection((args.host, args.port), timeout=5)
    sock.settimeout(max(0.1, deadline - time.monotonic()))
    sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    sock.sendall(hello(args.width, args.height, args.fps, args.bitrate, codec))
    log(f"probe: connected to {args.host}:{args.port}, hello sent "
        f"({args.width}x{args.height}@{args.fps} {args.codec} {args.bitrate} kbps)")

    kind, payload, flags, pts = read_packet(sock)
    if kind != TYPE_ACK:
        log(f"probe: expected helloAck (2), got packet type {kind}")
        return 1
    ack = decode_ack(payload)
    log(f"probe: ack {ack['status_name']} codec={ack['codec']} "
        f"{ack['width']}x{ack['height']}@{ack['fps']} transport={ack['transport']} "
        f"points={ack['point_width']:.0f}x{ack['point_height']:.0f} payload={ack['bytes']}B")
    if ack["status"] != 0:
        log("probe: the host refused the session; stopping")
        return 2

    capabilities = None
    videos = []
    total_video_bytes = 0
    rtt_ms = None
    ping_sent = None
    while time.monotonic() < deadline and len(videos) < args.frames:
        if ping_sent is None and videos:
            client_send = 0x0000_0001_0000_0002
            sock.sendall(packet(TYPE_PING, struct.pack(">Q", client_send)))
            ping_sent = (client_send, time.monotonic())
        try:
            kind, payload, flags, pts = read_packet(sock)
        except (socket.timeout, TimeoutError):
            log("probe: timed out waiting for a packet")
            break
        if kind == TYPE_CAPABILITIES:
            try:
                capabilities = json.loads(payload.decode("utf-8"))
            except (UnicodeDecodeError, json.JSONDecodeError) as error:
                log(f"probe: capabilities JSON is invalid: {error}")
                return 3
            log(f"probe: capabilities {json.dumps(capabilities, sort_keys=True)}")
        elif kind == TYPE_VIDEO:
            keyframe = bool(payload[8] & 1) if len(payload) > 8 else False
            data = payload[12:]
            total_video_bytes += len(data)
            videos.append((keyframe, len(data), struct.unpack(">Q", payload[:8])[0], data[:8].hex()))
            if len(videos) == 1:
                log(f"probe: video[0] keyframe={keyframe} pts_us={videos[0][2]} "
                    f"bytes={len(data)} head={videos[0][3]}")
                if not data.startswith(b"\x00\x00\x00\x01"):
                    log("probe: the first access unit does not start with an Annex-B start code")
                    return 4
        elif kind == TYPE_PONG and ping_sent is not None:
            echoed = struct.unpack(">Q", payload[:8])[0]
            rtt_ms = (time.monotonic() - ping_sent[1]) * 1000
            if echoed != ping_sent[0]:
                log(f"probe: pong echoed {echoed:#x}, expected {ping_sent[0]:#x}")
                return 5
            log(f"probe: pong rtt={rtt_ms:.1f} ms (client_send echoed exactly)")

    if capabilities is None:
        log("probe: no capabilities packet arrived")
        return 6
    if not videos:
        log("probe: no video packets arrived")
        return 7

    keyframes = sum(1 for keyframe, *_ in videos if keyframe)
    sizes = [size for _, size, _, _ in videos]
    pts_values = [pts for _, _, pts, _ in videos]
    log(f"probe: video packets={len(videos)} keyframes={keyframes} "
        f"bytes={total_video_bytes} size[min/avg/max]={min(sizes)}/{total_video_bytes // len(sizes)}/{max(sizes)}")
    log(f"probe: pts_us={pts_values[:6]}{'...' if len(pts_values) > 6 else ''} "
        f"monotonic={all(b >= a for a, b in zip(pts_values, pts_values[1:]))}")

    if args.audio:
        return check_audio(sock, args, deadline)

    if args.inject:
        # One move and one 'a' press/release. This moves the real pointer and
        # types on the host unless it was started with --view-only.
        sock.sendall(packet(TYPE_MOUSE, struct.pack(">HHBBhh", 100, 200, 0, 0, 0, 0)))
        sock.sendall(packet(TYPE_KEY, bytes([1, 0]) + struct.pack(">I", ord("a"))))
        sock.sendall(packet(TYPE_KEY, bytes([0, 0]) + struct.pack(">I", ord("a"))))
        log("probe: injected one pointer move and one key press/release")

    sock.close()
    log(f"probe: OK in {time.monotonic() - started:.2f}s")
    return 0


def check_audio(sock: socket.socket, args: argparse.Namespace, deadline: float) -> int:
    """Control 21 plus the audio packets it produces."""
    value = 1 if args.audio == "pcm" else 2
    sock.sendall(packet(TYPE_CONTROL, bytes([CONTROL_AUDIO]) + struct.pack(">I", value)))
    log(f"probe: control 21 = {value} ({args.audio}) sent")
    packets = []
    while time.monotonic() < deadline and len(packets) < args.audio_frames:
        try:
            kind, payload, _flags, _pts = read_packet(sock)
        except (socket.timeout, TimeoutError):
            break
        if kind != TYPE_AUDIO or len(payload) < 16:
            continue
        pts_us, sample_rate, channels, encoding, parameter = struct.unpack(">QIBBH", payload[:16])
        body = payload[16:]
        packets.append((pts_us, sample_rate, channels, encoding, parameter, body))
    if not packets:
        log("probe: no audio packets arrived after control 21")
        return 8
    pts = [entry[0] for entry in packets]
    encodings = {entry[3] for entry in packets}
    sizes = [len(entry[5]) for entry in packets]
    log(f"probe: audio packets={len(packets)} encodings="
        f"{sorted(AUDIO_ENCODINGS.get(code, str(code)) for code in encodings)} "
        f"rate={packets[0][1]} channels={packets[0][2]} parameter={packets[0][4]} "
        f"body[min/avg/max]={min(sizes)}/{sum(sizes) // len(sizes)}/{max(sizes)}")
    log(f"probe: audio pts_us={pts[:6]}{'...' if len(pts) > 6 else ''} "
        f"step_us={pts[1] - pts[0] if len(pts) > 1 else 0}")
    if len(encodings) != 1:
        log("probe: the encoding changed mid-collection (racy switch); rerun")
        return 9
    if args.audio == "pcm":
        # 20 ms of stereo i16: 960 frames * 2 channels * 2 bytes.
        if sizes[0] != 3840:
            log(f"probe: PCM body is {sizes[0]} bytes, expected 3840")
            return 10
        # PCM is the one little-endian body on the wire.
        samples = struct.unpack(f"<{len(packets[0][5]) // 2}h", packets[-1][5][:3840])
        peak = max(abs(value) for value in samples)
        log(f"probe: PCM peak={peak}/32767 on the last packet")
        if peak == 0:
            log("probe: the PCM stream is silent")
            return 11
    return 0


if __name__ == "__main__":
    sys.exit(main())
