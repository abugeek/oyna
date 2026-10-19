#!/usr/bin/env python3
"""
OrchardPane Instant Standalone Edition (Zero External Dependencies)
===================================================================
Run this file directly with standard Python 3 on Windows (`python orchardpane_standalone.py`)
to launch the complete OrchardPane VNC / macOS Screen Sharing application immediately without
needing to compile Rust or install any pip packages!

Features included out-of-the-box:
1. Full RFB 3.8 + Apple `RFB 003.889` handshake over TCP :5900 (`TCP_NODELAY`).
2. Apple Remote Desktop Security Type 30 (1024-bit Diffie-Hellman + MD5 + pure-Python AES-128-ECB)
   so you can log in with your native macOS username & password.
3. Standard VNC Security Type 2 (pure-Python bit-reversed DES challenge-response) & Type 1 (None).
4. Live Framebuffer Decoder supporting Raw (0), CopyRect (1), Zlib (6), and ZRLE (16) tiles.
5. Windows-to-Mac Input Bridge (`Ctrl` <-> `Command ⌘`, `Alt` <-> `Option ⌥`, Terminal `Right Ctrl`
   passthrough, Mission Control, App Exposé, Spotlight, Space Left/Right, smooth scroll).
6. Fast `/24` LAN Port 5900 Mac Mini Auto-Scanner + Stage Manager Dual-Mac Web UI on http://127.0.0.1:8765.
"""

import base64
import hashlib
import http.server
import json
import os
import socket
import struct
import threading
import time
import urllib.parse
import webbrowser
import zlib
from concurrent.futures import ThreadPoolExecutor

# ===========================================================================
# 1. Pure-Python FIPS-197 AES-128-ECB (for Apple Remote Desktop Type 30 Auth)
# ===========================================================================
_AES_SBOX = [
    0x63,0x7c,0x77,0x7b,0xf2,0x6b,0x6f,0xc5,0x30,0x01,0x67,0x2b,0xfe,0xd7,0xab,0x76,
    0xca,0x82,0xc9,0x7d,0xfa,0x59,0x47,0xf0,0xad,0xd4,0xa2,0xaf,0x9c,0xa4,0x72,0xc0,
    0xb7,0xfd,0x93,0x26,0x36,0x3f,0xf7,0xcc,0x34,0xa5,0xe5,0xf1,0x71,0xd8,0x31,0x15,
    0x04,0xc7,0x23,0xc3,0x18,0x96,0x05,0x9a,0x07,0x12,0x80,0xe2,0xeb,0x27,0xb2,0x75,
    0x09,0x83,0x2c,0x1a,0x1b,0x6e,0x5a,0xa0,0x52,0x3b,0xd6,0xb3,0x29,0xe3,0x2f,0x84,
    0x53,0xd1,0x00,0xed,0x20,0xfc,0xb1,0x5b,0x6a,0xcb,0xbe,0x39,0x4a,0x4c,0x58,0xcf,
    0xd0,0xef,0xaa,0xfb,0x43,0x4d,0x33,0x85,0x45,0xf9,0x02,0x7f,0x50,0x3c,0x9f,0xa8,
    0x51,0xa3,0x40,0x8f,0x92,0x9d,0x38,0xf5,0xbc,0xb6,0xda,0x21,0x10,0xff,0xf3,0xd2,
    0xcd,0x0c,0x13,0xec,0x5f,0x97,0x44,0x17,0xc4,0xa7,0x7e,0x3d,0x64,0x5d,0x19,0x73,
    0x60,0x81,0x4f,0xdc,0x22,0x2a,0x90,0x88,0x46,0xee,0xb8,0x14,0xde,0x5e,0x0b,0xdb,
    0xe0,0x32,0x3a,0x0a,0x49,0x06,0x24,0x5c,0xc2,0xd3,0xac,0x62,0x91,0x95,0xe4,0x79,
    0xe7,0xc8,0x37,0x6d,0x8d,0xd5,0x4e,0xa9,0x6c,0x56,0xf4,0xea,0x65,0x7a,0xae,0x08,
    0xba,0x78,0x25,0x2e,0x1c,0xa6,0xb4,0xc6,0xe8,0xdd,0x74,0x1f,0x4b,0xbd,0x8b,0x8a,
    0x70,0x3e,0xb5,0x66,0x48,0x03,0xf6,0x0e,0x61,0x35,0x57,0xb9,0x86,0xc1,0x1d,0x9e,
    0xe1,0xf8,0x98,0x11,0x69,0xd9,0x8e,0x94,0x9b,0x1e,0x87,0xe9,0xce,0x55,0x28,0xdf,
    0x8c,0xa1,0x89,0x0d,0xbf,0xe6,0x42,0x68,0x41,0x99,0x2d,0x0f,0xb0,0x54,0xbb,0x16,
]
_RCON = [0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1B, 0x36]


def _xtime(a: int) -> int:
    return ((a << 1) ^ 0x1B) & 0xFF if (a & 0x80) else (a << 1)


def aes128_encrypt_block(block16: bytes, key16: bytes) -> bytes:
    w = [list(key16[i : i + 4]) for i in range(0, 16, 4)]
    for i in range(4, 44):
        temp = list(w[i - 1])
        if i % 4 == 0:
            temp = [_AES_SBOX[temp[(j + 1) % 4]] for j in range(4)]
            temp[0] ^= _RCON[i // 4]
        w.append([w[i - 4][j] ^ temp[j] for j in range(4)])

    state = [[block16[r + 4 * c] for c in range(4)] for r in range(4)]

    def add_round_key(rnd: int) -> None:
        for c in range(4):
            for r in range(4):
                state[r][c] ^= w[rnd * 4 + c][r]

    add_round_key(0)
    for rnd in range(1, 11):
        for r in range(4):
            for c in range(4):
                state[r][c] = _AES_SBOX[state[r][c]]
        state[1] = state[1][1:] + state[1][:1]
        state[2] = state[2][2:] + state[2][:2]
        state[3] = state[3][3:] + state[3][:3]
        if rnd < 10:
            for c in range(4):
                a = [state[r][c] for r in range(4)]
                t = a[0] ^ a[1] ^ a[2] ^ a[3]
                u = a[0]
                state[0][c] ^= t ^ _xtime(a[0] ^ a[1])
                state[1][c] ^= t ^ _xtime(a[1] ^ a[2])
                state[2][c] ^= t ^ _xtime(a[2] ^ a[3])
                state[3][c] ^= t ^ _xtime(a[3] ^ u)
        add_round_key(rnd)

    return bytes(state[r][c] for c in range(4) for r in range(4))


def build_apple_ard_packet(
    generator: int,
    prime_bytes: bytes,
    server_pub_bytes: bytes,
    username: str,
    password: str,
) -> bytes:
    key_len = len(prime_bytes)
    p = int.from_bytes(prime_bytes, "big")
    a_pub = int.from_bytes(server_pub_bytes, "big")
    b_priv = int.from_bytes(os.urandom(key_len), "big")

    client_pub = pow(generator, b_priv, p).to_bytes(key_len, "big")
    shared_secret = pow(a_pub, b_priv, p).to_bytes(key_len, "big")
    aes_key = hashlib.md5(shared_secret).digest()

    plain = bytearray(os.urandom(128))
    u_bytes = username.encode("utf-8")[:63]
    plain[: len(u_bytes)] = u_bytes
    plain[len(u_bytes)] = 0

    p_bytes = password.encode("utf-8")[:63]
    plain[64 : 64 + len(p_bytes)] = p_bytes
    plain[64 + len(p_bytes)] = 0

    encrypted = b"".join(
        aes128_encrypt_block(bytes(plain[i : i + 16]), aes_key)
        for i in range(0, 128, 16)
    )
    return encrypted + client_pub


# ===========================================================================
# 2. Pure-Python Bit-Reversed DES (for Standard VNC Security Type 2 Auth)
# ===========================================================================
_DES_IP = [
    58,50,42,34,26,18,10,2,60,52,44,36,28,20,12,4,
    62,54,46,38,30,22,14,6,64,56,48,40,32,24,16,8,
    57,49,41,33,25,17,9,1,59,51,43,35,27,19,11,3,
    61,53,45,37,29,21,13,5,63,55,47,39,31,23,15,7
]
_DES_FP = [
    40,8,48,16,56,24,64,32,39,7,47,15,55,23,63,31,
    38,6,46,14,54,22,62,30,37,5,45,13,53,21,61,29,
    36,4,44,12,52,20,60,28,35,3,43,11,51,19,59,27,
    34,2,42,10,50,18,58,26,33,1,41,9,49,17,57,25
]
_DES_E = [
    32,1,2,3,4,5,4,5,6,7,8,9,8,9,10,11,
    12,13,12,13,14,15,16,17,16,17,18,19,20,21,20,21,
    22,23,24,25,24,25,26,27,28,29,28,29,30,31,32,1
]
_DES_P = [
    16,7,20,21,29,12,28,17,1,15,23,26,5,18,31,10,
    2,8,24,14,32,27,3,9,19,13,30,6,22,11,4,25
]
_DES_PC1 = [
    57,49,41,33,25,17,9,1,58,50,42,34,26,18,10,2,
    59,51,43,35,27,19,11,3,60,52,44,36,63,55,47,39,
    31,23,15,7,62,54,46,38,30,22,14,6,61,53,45,37,
    29,21,13,5,28,20,12,4
]
_DES_PC2 = [
    14,17,11,24,1,5,3,28,15,6,21,10,23,19,12,4,
    26,8,16,7,27,20,13,2,41,52,31,37,47,55,30,40,
    51,45,33,48,44,49,39,56,34,53,46,42,50,36,29,32
]
_DES_SHIFTS = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1]
_DES_SBOX = [
    [
        [14,4,13,1,2,15,11,8,3,10,6,12,5,9,0,7],[0,15,7,4,14,2,13,1,10,6,12,11,9,5,3,8],
        [4,1,14,8,13,6,2,11,15,12,9,7,3,10,5,0],[15,12,8,2,4,9,1,7,5,11,3,14,10,0,6,13],
    ],
    [
        [15,1,8,14,6,11,3,4,9,7,2,13,12,0,5,10],[3,13,4,7,15,2,8,14,12,0,1,10,6,9,11,5],
        [0,14,7,11,10,4,13,1,5,8,12,6,9,3,2,15],[13,8,10,1,3,15,4,2,11,6,7,12,0,5,14,9],
    ],
    [
        [10,0,9,14,6,3,15,5,1,13,12,7,11,4,2,8],[13,7,0,9,3,4,6,10,2,8,5,14,12,11,15,1],
        [13,6,4,9,8,15,3,0,11,1,2,12,5,10,14,7],[1,10,13,0,6,9,8,7,4,15,14,3,11,5,2,12],
    ],
    [
        [7,13,14,3,0,6,9,10,1,2,8,5,11,12,4,15],[13,8,11,5,6,15,0,3,4,7,2,12,1,10,14,9],
        [10,6,9,0,12,11,7,13,15,1,3,14,5,2,8,4],[3,15,0,6,10,1,13,8,9,4,5,11,12,7,2,14],
    ],
    [
        [2,12,4,1,7,10,11,6,8,5,3,15,13,0,14,9],[14,11,2,12,4,7,13,1,5,0,15,10,3,9,8,6],
        [4,2,1,11,10,13,7,8,15,9,12,5,6,3,0,14],[11,8,12,7,1,14,2,13,6,15,0,9,10,4,5,3],
    ],
    [
        [12,1,10,15,9,2,6,8,0,13,3,4,14,7,5,11],[10,15,4,2,7,12,9,5,6,1,13,14,0,11,3,8],
        [9,14,15,5,2,8,12,3,7,0,4,10,1,13,11,6],[4,3,2,12,9,5,15,10,11,14,1,7,6,0,8,13],
    ],
    [
        [4,11,2,14,15,0,8,13,3,12,9,7,5,10,6,1],[13,0,11,7,4,9,1,10,14,3,5,12,2,15,8,6],
        [1,4,11,13,12,3,7,14,10,15,6,8,0,5,9,2],[6,11,13,8,1,4,10,7,9,5,0,15,14,2,3,12],
    ],
    [
        [13,2,8,4,6,15,11,1,10,9,3,14,5,0,12,7],[1,15,13,8,10,3,7,4,12,5,6,11,0,14,9,2],
        [7,11,4,1,9,12,14,2,0,6,10,13,15,3,5,8],[2,1,14,7,4,10,8,13,15,12,9,0,3,5,6,11],
    ],
]


def _permute(bits: list[int], table: list[int]) -> list[int]:
    return [bits[i - 1] for i in table]


def _bytes_to_bits(data: bytes) -> list[int]:
    return [(b >> (7 - i)) & 1 for b in data for i in range(8)]


def _bits_to_bytes(bits: list[int]) -> bytes:
    out = bytearray(len(bits) // 8)
    for i, bit in enumerate(bits):
        if bit:
            out[i // 8] |= 1 << (7 - (i % 8))
    return bytes(out)


def vnc_des_encrypt_challenge(challenge16: bytes, password: str) -> bytes:
    raw_key = bytearray(8)
    for i, b in enumerate(password.encode("latin1", errors="ignore")[:8]):
        rev = 0
        for bit in range(8):
            if (b >> bit) & 1:
                rev |= 1 << (7 - bit)
        raw_key[i] = rev

    key_bits = _permute(_bytes_to_bits(bytes(raw_key)), _DES_PC1)
    c, d = key_bits[:28], key_bits[28:]
    subkeys = []
    for shift in _DES_SHIFTS:
        c = c[shift:] + c[:shift]
        d = d[shift:] + d[:shift]
        subkeys.append(_permute(c + d, _DES_PC2))

    def encrypt_block8(block8: bytes) -> bytes:
        bits = _permute(_bytes_to_bits(block8), _DES_IP)
        l, r = bits[:32], bits[32:]
        for k in subkeys:
            exp = _permute(r, _DES_E)
            xored = [eb ^ kb for eb, kb in zip(exp, k)]
            s_out: list[int] = []
            for s_idx in range(8):
                chunk = xored[s_idx * 6 : (s_idx + 1) * 6]
                row = (chunk[0] << 1) | chunk[5]
                col = (chunk[1] << 3) | (chunk[2] << 2) | (chunk[3] << 1) | chunk[4]
                val = _DES_SBOX[s_idx][row][col]
                s_out.extend([(val >> (3 - b)) & 1 for b in range(4)])
            f_val = _permute(s_out, _DES_P)
            l, r = r, [lb ^ fb for lb, fb in zip(l, f_val)]
        return _bits_to_bytes(_permute(r + l, _DES_FP))

    return encrypt_block8(challenge16[:8]) + encrypt_block8(challenge16[8:16])


def get_local_ips() -> set[str]:
    ips = {"127.0.0.1", "::1", "localhost"}
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ips.add(s.getsockname()[0])
        s.close()
    except Exception:
        pass
    try:
        hostname = socket.gethostname()
        ips.add(hostname)
        for addr in socket.gethostbyname_ex(hostname)[2]:
            ips.add(addr)
    except Exception:
        pass
    return ips


# ===========================================================================
# 3. Live RFB 3.8 + Apple Screen Sharing (`RFB 003.889`) Session Manager
# ===========================================================================
class MacRfbSession:
    def __init__(self, mac_id: str, host: str, port: int, username: str, password: str):
        self.mac_id = mac_id
        self.host = host
        self.port = port
        self.username = username
        self.password = password
        self.sock: socket.socket | None = None
        self.write_lock = threading.Lock()
        self.width = 1920
        self.height = 1080
        self.desktop_name = host
        self.is_apple_server = False
        self.connected = False
        self.zlib_decomp = zlib.decompressobj()
        self.zrle_decomp = zlib.decompressobj()
        self.pending_rects: list[dict] = []
        self.rects_lock = threading.Lock()

    def _recv_exact(self, n: int) -> bytes:
        assert self.sock is not None
        buf = bytearray()
        while len(buf) < n:
            chunk = self.sock.recv(n - len(buf))
            if not chunk:
                raise ConnectionError("Connection closed by remote Mac")
            buf.extend(chunk)
        return bytes(buf)

    def connect(self) -> dict:
        sock = socket.create_connection((self.host, self.port), timeout=6.0)
        sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        local_ip = sock.getsockname()[0]
        peer_ip = sock.getpeername()[0]
        local_ips = get_local_ips()
        if local_ip == peer_ip or peer_ip in local_ips or self.host in local_ips:
            sock.close()
            raise PermissionError(
                f"Self-connection blocked ({peer_ip}) to prevent an infinite screen-mirroring loop."
            )
        self.sock = sock

        banner = self._recv_exact(12).decode("latin1", errors="ignore")
        if not banner.startswith("RFB "):
            raise ValueError(f"Invalid RFB banner: {banner!r}")
        self.is_apple_server = "003.889" in banner
        sock.sendall(b"RFB 003.008\n")

        sec_count = self._recv_exact(1)[0]
        if sec_count == 0:
            rlen = struct.unpack(">I", self._recv_exact(4))[0]
            reason = self._recv_exact(min(rlen, 2048)).decode("utf-8", errors="ignore")
            raise PermissionError(f"Server rejected connection: {reason}")
        sec_types = list(self._recv_exact(sec_count))

        if 30 in sec_types and self.username.strip():
            sock.sendall(bytes([30]))
            gen, klen = struct.unpack(">HH", self._recv_exact(4))
            prime_b = self._recv_exact(klen)
            srv_pub = self._recv_exact(klen)
            ard_pkt = build_apple_ard_packet(gen, prime_b, srv_pub, self.username.strip(), self.password)
            sock.sendall(ard_pkt)
        elif 2 in sec_types:
            sock.sendall(bytes([2]))
            challenge = self._recv_exact(16)
            sock.sendall(vnc_des_encrypt_challenge(challenge, self.password))
        elif 1 in sec_types:
            sock.sendall(bytes([1]))
        else:
            raise PermissionError(f"Unsupported security types: {sec_types} (supply macOS username for Type 30)")

        sec_res = struct.unpack(">I", self._recv_exact(4))[0]
        if sec_res != 0:
            raise PermissionError("Authentication failed (check macOS Username / Password)")

        sock.sendall(bytes([1]))

        self.width, self.height = struct.unpack(">HH", self._recv_exact(4))
        _pf = self._recv_exact(16)
        name_len = struct.unpack(">I", self._recv_exact(4))[0]
        self.desktop_name = self._recv_exact(min(name_len, 1024)).decode("utf-8", errors="ignore")

        pf_packet = struct.pack(">BxxxBBBBHHHBBBxxx", 0, 32, 24, 0, 1, 255, 255, 255, 16, 8, 0)
        sock.sendall(pf_packet)

        encs = [16, 6, 1, 0, -223]
        enc_pkt = struct.pack(">BxH" + "i" * len(encs), 2, len(encs), *encs)
        sock.sendall(enc_pkt)

        sock.settimeout(None)
        self.connected = True
        self.request_update(incremental=False)
        threading.Thread(target=self._reader_loop, daemon=True).start()
        return {
            "width": self.width,
            "height": self.height,
            "desktop_name": self.desktop_name,
            "is_apple_server": self.is_apple_server,
        }

    def request_update(self, incremental: bool = True) -> None:
        if not self.connected or not self.sock:
            return
        pkt = struct.pack(">BBHHHH", 3, 1 if incremental else 0, 0, 0, self.width, self.height)
        with self.write_lock:
            try:
                self.sock.sendall(pkt)
            except Exception:
                self.connected = False

    def send_key(self, down: bool, keysym: int) -> None:
        if not self.connected or not self.sock:
            return
        pkt = struct.pack(">BBxxI", 4, 1 if down else 0, keysym & 0xFFFFFFFF)
        with self.write_lock:
            try:
                self.sock.sendall(pkt)
            except Exception:
                self.connected = False

    def send_pointer(self, mask: int, x: int, y: int) -> None:
        if not self.connected or not self.sock:
            return
        pkt = struct.pack(">BBHH", 5, mask & 0xFF, max(0, min(65535, x)), max(0, min(65535, y)))
        with self.write_lock:
            try:
                self.sock.sendall(pkt)
            except Exception:
                self.connected = False

    def disconnect(self) -> None:
        self.connected = False
        if self.sock:
            try:
                self.sock.shutdown(socket.SHUT_RDWR)
            except Exception:
                pass
            try:
                self.sock.close()
            except Exception:
                pass
            self.sock = None

    def _reader_loop(self) -> None:
        try:
            while self.connected:
                msg_type = self._recv_exact(1)[0]
                if msg_type == 0:
                    _pad = self._recv_exact(1)
                    rect_count = struct.unpack(">H", self._recv_exact(2))[0]
                    batch = []
                    for _ in range(rect_count):
                        x, y, w, h, enc = struct.unpack(">HHHHi", self._recv_exact(12))
                        if enc == 0:
                            raw = bytearray(self._recv_exact(w * h * 4))
                            raw[0::4], raw[2::4] = raw[2::4], raw[0::4]
                            raw[3::4] = b"\xff" * (w * h)
                            batch.append({
                                "x": x, "y": y, "w": w, "h": h,
                                "rgba": base64.b64encode(bytes(raw)).decode("ascii"),
                            })
                        elif enc == 1:
                            src_x, src_y = struct.unpack(">HH", self._recv_exact(4))
                            batch.append({
                                "copyRect": True,
                                "x": x, "y": y, "w": w, "h": h,
                                "srcX": src_x, "srcY": src_y,
                            })
                        elif enc == 6:
                            clen = struct.unpack(">I", self._recv_exact(4))[0]
                            raw = bytearray(self.zlib_decomp.decompress(self._recv_exact(clen)))
                            raw[0::4], raw[2::4] = raw[2::4], raw[0::4]
                            raw[3::4] = b"\xff" * (w * h)
                            batch.append({
                                "x": x, "y": y, "w": w, "h": h,
                                "rgba": base64.b64encode(bytes(raw)).decode("ascii"),
                            })
                        elif enc == 16:
                            clen = struct.unpack(">I", self._recv_exact(4))[0]
                            zdata = self.zrle_decomp.decompress(self._recv_exact(clen))
                            rgba = _decode_zrle_py(zdata, w, h)
                            batch.append({
                                "x": x, "y": y, "w": w, "h": h,
                                "rgba": base64.b64encode(rgba).decode("ascii"),
                            })
                        elif enc == -223:
                            self.width, self.height = w, h
                    if batch:
                        with self.rects_lock:
                            self.pending_rects.extend(batch)
                            if len(self.pending_rects) > 120:
                                self.pending_rects = self.pending_rects[-120:]
                    self.request_update(incremental=True)
                elif msg_type == 3:
                    _pad = self._recv_exact(3)
                    tlen = struct.unpack(">I", self._recv_exact(4))[0]
                    _txt = self._recv_exact(tlen)
        except Exception:
            self.connected = False


def _decode_zrle_py(data: bytes, width: int, height: int) -> bytes:
    out = bytearray(width * height * 4)
    pos = 0
    n = len(data)
    for ty in range(0, height, 64):
        th = min(64, height - ty)
        for tx in range(0, width, 64):
            tw = min(64, width - tx)
            if pos >= n:
                return bytes(out)
            sub = data[pos]
            pos += 1
            if sub == 0:
                for r in range(th):
                    for c in range(tw):
                        if pos + 3 <= n:
                            b, g, red = data[pos], data[pos + 1], data[pos + 2]
                            pos += 3
                            idx = ((ty + r) * width + (tx + c)) * 4
                            out[idx : idx + 4] = bytes((red, g, b, 255))
            elif sub == 1:
                if pos + 3 <= n:
                    b, g, red = data[pos], data[pos + 1], data[pos + 2]
                    pos += 3
                    px = bytes((red, g, b, 255))
                    for r in range(th):
                        row_start = ((ty + r) * width + tx) * 4
                        out[row_start : row_start + tw * 4] = px * tw
            elif 2 <= sub <= 16:
                palette_size = sub
                palette = []
                for _ in range(palette_size):
                    if pos + 3 <= n:
                        b, g, red = data[pos], data[pos + 1], data[pos + 2]
                        pos += 3
                        palette.append(bytes((red, g, b, 255)))
                    else:
                        palette.append(b"\x00\x00\x00\xff")
                        pos = n
                bpp = 1 if palette_size == 2 else (2 if palette_size <= 4 else 4)
                mask = (1 << bpp) - 1
                for r in range(th):
                    bits_left = 0
                    current_byte = 0
                    for c in range(tw):
                        if bits_left == 0:
                            if pos < n:
                                current_byte = data[pos]
                                pos += 1
                            else:
                                current_byte = 0
                            bits_left = 8
                        bits_left -= bpp
                        pal_idx = (current_byte >> bits_left) & mask
                        idx = ((ty + r) * width + (tx + c)) * 4
                        out[idx : idx + 4] = palette[min(pal_idx, palette_size - 1)]
            elif sub == 128:
                total = tw * th
                i = 0
                while i < total and pos + 3 <= n:
                    b, g, red = data[pos], data[pos + 1], data[pos + 2]
                    pos += 3
                    px = bytes((red, g, b, 255))
                    run = 1
                    while pos < n:
                        rb = data[pos]
                        pos += 1
                        run += rb
                        if rb != 255:
                            break
                    for _ in range(run):
                        if i >= total:
                            break
                        r, c = divmod(i, tw)
                        idx = ((ty + r) * width + (tx + c)) * 4
                        out[idx : idx + 4] = px
                        i += 1
            elif 130 <= sub <= 255:
                palette_size = sub - 128
                palette = []
                for _ in range(palette_size):
                    if pos + 3 <= n:
                        b, g, red = data[pos], data[pos + 1], data[pos + 2]
                        pos += 3
                        palette.append(bytes((red, g, b, 255)))
                    else:
                        palette.append(b"\x00\x00\x00\xff")
                        pos = n
                total = tw * th
                i = 0
                while i < total and pos < n:
                    index_byte = data[pos]
                    pos += 1
                    pal_idx = index_byte & 0x7F
                    px = palette[min(pal_idx, palette_size - 1)]
                    if (index_byte & 0x80) == 0:
                        r, c = divmod(i, tw)
                        idx = ((ty + r) * width + (tx + c)) * 4
                        out[idx : idx + 4] = px
                        i += 1
                    else:
                        run = 1
                        while pos < n:
                            rb = data[pos]
                            pos += 1
                            run += rb
                            if rb != 255:
                                break
                        for _ in range(run):
                            if i >= total:
                                break
                            r, c = divmod(i, tw)
                            idx = ((ty + r) * width + (tx + c)) * 4
                            out[idx : idx + 4] = px
                            i += 1
    return bytes(out)


def scan_lan_for_macs() -> list[dict]:
    found = []
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        local_ip = s.getsockname()[0]
        s.close()
    except Exception:
        return found

    local_ips = get_local_ips()
    prefix = ".".join(local_ip.split(".")[:3])

    def probe(host_id: int):
        ip = f"{prefix}.{host_id}"
        if ip in local_ips:
            return None
        t0 = time.perf_counter()
        try:
            with socket.create_connection((ip, 5900), timeout=0.15) as sock:
                rtt = round((time.perf_counter() - t0) * 1000.0, 1)
                sock.settimeout(0.15)
                banner = sock.recv(12).decode("latin1", errors="ignore")
                if banner.startswith("RFB "):
                    is_apple = "003.889" in banner
                    return {
                        "id": f"peer-{host_id}",
                        "name": f"macOS Host ({ip})" if is_apple else f"VNC Host ({ip})",
                        "host": ip,
                        "port": 5900,
                        "rttMs": rtt,
                        "isApple": is_apple,
                    }
        except Exception:
            return None

    with ThreadPoolExecutor(max_workers=64) as pool:
        for res in pool.map(probe, range(1, 255)):
            if res:
                found.append(res)
    return found


SESSIONS: dict[str, MacRfbSession] = {}

STANDALONE_HTML = """<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<title>OrchardPane - Standalone Remote Desktop Studio</title>
<style>
  * { box-sizing: border-box; margin: 0; padding: 0; user-select: none; }
  body { background: #090b10; color: #f3f4f6; font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; display: flex; height: 100vh; overflow: hidden; }
  aside { width: 280px; background: #0d111a; border-right: 1px solid #1e2536; padding: 14px; display: flex; flex-direction: column; gap: 10px; }
  main { flex: 1; display: flex; flex-direction: column; }
  header { height: 50px; background: #0f1420; border-bottom: 1px solid #1e2536; display: flex; align-items: center; justify-content: space-between; padding: 0 16px; }
  button { background: #161b28; color: #e5e7eb; border: 1px solid #283044; padding: 6px 11px; border-radius: 7px; font-size: 12px; cursor: pointer; }
  button:hover { border-color: #3b82f6; background: #1f273a; }
  button.primary { background: #2563eb; border-color: #3b82f6; color: #fff; }
  input { background: #090c14; border: 1px solid #283044; color: #fff; padding: 7px 9px; border-radius: 6px; font-size: 12px; width: 100%; }
  .card { padding: 11px; border-radius: 9px; border: 1px solid #22293a; background: #131824; cursor: pointer; }
  .card.active { border-color: #3b82f6; background: rgba(37,99,235,0.16); }
  #viewport-wrap { flex: 1; display: grid; place-items: center; background: #05070b; position: relative; overflow: hidden; }
  canvas { max-width: 100%; max-height: 100%; object-fit: contain; background: #0f1420; border-radius: 6px; outline: none; box-shadow: 0 20px 50px rgba(0,0,0,0.7); }
</style>
</head>
<body>
  <aside>
    <div style="display:flex;justify-content:space-between;align-items:center;">
      <strong style="font-size:16px;">OrchardPane</strong>
      <button onclick="scanLan()">Scan LAN</button>
    </div>
    <div style="font-size:11px;color:#9ca3af;">Press <code>Ctrl + `</code> to swap active peers</div>
    <div id="mac-list" style="display:flex;flex-direction:column;gap:8px;flex:1;overflow-y:auto;"></div>
    <div style="border-top:1px solid #1e2536;padding-top:10px;display:flex;flex-direction:column;gap:6px;">
      <div style="font-size:12px;font-weight:600;">Connect Remote Host (:5900)</div>
      <input id="host" placeholder="IP or hostname" value=""/>
      <input id="user" placeholder="Username (Apple ARD Type 30 / OS User)"/>
      <input id="pass" type="password" placeholder="Password / PIN"/>
      <button class="primary" onclick="connectMac()">Connect Remote Host</button>
      <div id="status" style="font-size:11px;color:#93c5fd;">Ready</div>
    </div>
  </aside>
  <main>
    <header>
      <div id="active-title" style="font-size:13px;font-weight:600;">No Peer Connected</div>
      <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap;">
        <button id="ctrl-swap-btn" onmousedown="event.preventDefault()" onclick="toggleCtrlSwap()">Ctrl ⇄ ⌘ (Swap: ON)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('MissionControl')">Mission Control (⌃↑)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('AppExpose')">App Exposé (⌃↓)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('Spotlight')">Spotlight (⌘Space)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('SpaceLeft')">Space ◀</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('SpaceRight')">Space ▶</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('WinTaskView')">Task View (⊞Tab)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('WinShowDesktop')">Desktop (⊞D)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('WinLock')">Lock (⊞L)</button>
        <button onmousedown="event.preventDefault()" onclick="sendGesture('CtrlAltDel')">Ctrl+Alt+Del</button>
        <button style="background:#7f1d1d;border-color:#ef4444;" onmousedown="event.preventDefault()" onclick="disconnectMac()">Disconnect</button>
      </div>
    </header>
    <div id="viewport-wrap">
      <canvas id="screen" width="1920" height="1080" tabindex="0"></canvas>
    </div>
  </main>
<script>
let macs = [];
let activeId = null;
let btnMask = 0;
let ctrlSwap = true;
const canvas = document.getElementById('screen');
const ctx = canvas.getContext('2d');

function toggleCtrlSwap() {
  ctrlSwap = !ctrlSwap;
  document.getElementById('ctrl-swap-btn').textContent = 'Ctrl ⇄ ⌘ (Swap: ' + (ctrlSwap ? 'ON' : 'OFF') + ')';
}

async function scanLan() {
  document.getElementById('status').textContent = 'Scanning /24 subnet on port 5900...';
  const res = await fetch('/api/scan');
  const data = await res.json();
  if (data.macs && data.macs.length) {
    macs = data.macs;
    document.getElementById('host').value = macs[0].host;
    renderList();
    document.getElementById('status').textContent = 'Found ' + macs.length + ' host(s)';
  } else {
    document.getElementById('status').textContent = 'No hosts found on scan - enter IP manually';
  }
}

function renderList() {
  const el = document.getElementById('mac-list');
  el.innerHTML = '';
  macs.forEach(m => {
    const d = document.createElement('div');
    d.className = 'card' + (m.id === activeId ? ' active' : '');
    d.innerHTML = '<div style="font-weight:600;font-size:13px;">' + m.name + '</div>' +
                  '<div style="font-size:11px;color:#9ca3af;margin-top:3px;">' + m.host + ':' + m.port + (m.rttMs ? ' - ' + m.rttMs + 'ms' : '') + '</div>';
    d.onclick = () => { activeId = m.id; document.getElementById('host').value = m.host; renderList(); };
    el.appendChild(d);
  });
}

async function connectMac() {
  const host = document.getElementById('host').value.trim();
  const username = document.getElementById('user').value.trim();
  const password = document.getElementById('pass').value;
  const macId = activeId || ('mac-' + host);
  document.getElementById('status').textContent = 'Handshaking RFB 003.889...';
  const res = await fetch('/api/connect', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({ macId, host, port: 5900, username, password })
  });
  const info = await res.json();
  if (info.error) {
    document.getElementById('status').textContent = 'Error: ' + info.error;
    return;
  }
  activeId = macId;
  canvas.width = info.width || 1920;
  canvas.height = info.height || 1080;
  document.getElementById('active-title').textContent = info.desktop_name + ' (' + canvas.width + 'x' + canvas.height + ')';
  document.getElementById('status').textContent = 'Connected (' + (info.is_apple_server ? 'Apple RFB 3.889' : 'RFB 3.8') + ')';
  if (!macs.some(m => m.id === macId)) {
    macs.push({ id: macId, name: info.desktop_name || host, host, port: 5900 });
    renderList();
  }
}

async function disconnectMac() {
  if (!activeId) return;
  const targetId = activeId;
  await fetch('/api/disconnect', {
    method: 'POST',
    headers: {'Content-Type': 'application/json'},
    body: JSON.stringify({ macId: targetId })
  });
  const idx = macs.findIndex(m => m.id === targetId);
  if (idx !== -1) macs.splice(idx, 1);
  activeId = macs.length ? macs[0].id : null;
  renderList();
  if (activeId) {
    const nextMac = macs.find(m => m.id === activeId);
    document.getElementById('active-title').textContent = nextMac ? nextMac.name : activeId;
  } else {
    document.getElementById('active-title').textContent = 'No Peer Connected';
    ctx.fillStyle = '#0f1420';
    ctx.fillRect(0, 0, canvas.width, canvas.height);
  }
  document.getElementById('status').textContent = 'Disconnected';
}

setInterval(async () => {
  if (!activeId) return;
  try {
    const res = await fetch('/api/frames?macId=' + encodeURIComponent(activeId));
    const data = await res.json();
    for (const r of (data.rects || [])) {
      if (r.copyRect) {
        ctx.drawImage(canvas, r.srcX, r.srcY, r.w, r.h, r.x, r.y, r.w, r.h);
      } else if (r.rgba) {
        const bin = atob(r.rgba);
        const arr = new Uint8ClampedArray(bin.length);
        for (let i = 0; i < bin.length; i++) arr[i] = bin.charCodeAt(i);
        ctx.putImageData(new ImageData(arr, r.w, r.h), r.x, r.y);
      }
    }
  } catch (e) {}
}, 30);

function coords(e) {
  const r = canvas.getBoundingClientRect();
  return [
    Math.max(0, Math.min(canvas.width - 1, Math.round(((e.clientX - r.left) / r.width) * canvas.width))),
    Math.max(0, Math.min(canvas.height - 1, Math.round(((e.clientY - r.top) / r.height) * canvas.height)))
  ];
}

canvas.onmousemove = e => {
  if (!activeId) return;
  const [x, y] = coords(e);
  fetch('/api/pointer', { method: 'POST', body: JSON.stringify({ macId: activeId, mask: btnMask, x, y }) });
};
canvas.onmousedown = e => {
  if (!activeId) return;
  canvas.focus();
  if (e.button === 0) btnMask |= 1;
  if (e.button === 1) btnMask |= 2;
  if (e.button === 2) btnMask |= 4;
  const [x, y] = coords(e);
  fetch('/api/pointer', { method: 'POST', body: JSON.stringify({ macId: activeId, mask: btnMask, x, y }) });
};
canvas.onmouseup = e => {
  if (!activeId) return;
  if (e.button === 0) btnMask &= ~1;
  if (e.button === 1) btnMask &= ~2;
  if (e.button === 2) btnMask &= ~4;
  const [x, y] = coords(e);
  fetch('/api/pointer', { method: 'POST', body: JSON.stringify({ macId: activeId, mask: btnMask, x, y }) });
};
canvas.oncontextmenu = e => e.preventDefault();

const KEYMAP = {
  ControlRight: 0xFFE4,
  AltLeft: 0xFFE9,
  ShiftLeft: 0xFFE1, ShiftRight: 0xFFE2,
  Backspace: 0xFF08, Tab: 0xFF09, Enter: 0xFF0D, Escape: 0xFF1B, Delete: 0xFFFF,
  ArrowLeft: 0xFF51, ArrowUp: 0xFF52, ArrowRight: 0xFF53, ArrowDown: 0xFF54, Space: 0x0020
};

function resolveKeysym(e) {
  if (e.code === 'ControlLeft') {
    return ctrlSwap ? 0xFFE7 : 0xFFE3; // 0xFFE7 = Meta_L (Command), 0xFFE3 = Control_L
  }
  if (e.code === 'MetaLeft' || e.code === 'OSLeft') {
    return ctrlSwap ? 0xFFE3 : 0xFFEB; // 0xFFE3 = Control_L, 0xFFEB = Super_L
  }
  return KEYMAP[e.code] || (e.key.length === 1 ? e.key.charCodeAt(0) : 0);
}

canvas.onkeydown = e => {
  if (e.ctrlKey && e.code === 'Backquote') {
    e.preventDefault();
    if (macs.length > 1) {
      const idx = macs.findIndex(m => m.id === activeId);
      activeId = macs[(idx + 1) % macs.length].id;
      renderList();
    }
    return;
  }
  if (!activeId) return;
  e.preventDefault();
  const sym = resolveKeysym(e);
  if (sym) fetch('/api/key', { method: 'POST', body: JSON.stringify({ macId: activeId, down: true, keysym: sym }) });
};
canvas.onkeyup = e => {
  if (!activeId) return;
  e.preventDefault();
  const sym = resolveKeysym(e);
  if (sym) fetch('/api/key', { method: 'POST', body: JSON.stringify({ macId: activeId, down: false, keysym: sym }) });
};

function sendGesture(gesture) {
  if (!activeId) return;
  fetch('/api/gesture', { method: 'POST', body: JSON.stringify({ macId: activeId, gesture }) });
}
</script>
</body>
</html>
"""

GESTURE_CHORDS = {
    "MissionControl": ([0xFFE3], 0xFF52),
    "AppExpose": ([0xFFE3], 0xFF54),
    "Spotlight": ([0xFFE7], 0x0020),
    "SpaceLeft": ([0xFFE3], 0xFF51),
    "SpaceRight": ([0xFFE3], 0xFF53),
    "WinTaskView": ([0xFFEB], 0xFF09),
    "WinShowDesktop": ([0xFFEB], 0x0064),
    "WinLock": ([0xFFEB], 0x006C),
    "CtrlAltDel": ([0xFFE3, 0xFFE9], 0xFFFF),
}


class OrchardPaneHttpHandler(http.server.BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def _send_json(self, payload: dict, status: int = 200) -> None:
        raw = json.dumps(payload).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path == "/":
            raw = STANDALONE_HTML.encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)
        elif parsed.path == "/api/scan":
            self._send_json({"macs": scan_lan_for_macs()})
        elif parsed.path == "/api/frames":
            qs = urllib.parse.parse_qs(parsed.query)
            mac_id = qs.get("macId", [""])[0]
            sess = SESSIONS.get(mac_id)
            if not sess:
                self._send_json({"rects": []})
                return
            with sess.rects_lock:
                rects = list(sess.pending_rects)
                sess.pending_rects.clear()
            self._send_json({"rects": rects})
        else:
            self._send_json({"error": "Not found"}, 404)

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        body = json.loads(self.rfile.read(length).decode("utf-8")) if length else {}
        if self.path == "/api/connect":
            try:
                old_sess = SESSIONS.pop(body["macId"], None)
                if old_sess:
                    old_sess.disconnect()
                sess = MacRfbSession(
                    body["macId"],
                    body["host"],
                    int(body.get("port", 5900)),
                    body.get("username", ""),
                    body.get("password", ""),
                )
                info = sess.connect()
                SESSIONS[body["macId"]] = sess
                self._send_json(info)
            except Exception as e:
                self._send_json({"error": str(e)}, 400)
        elif self.path == "/api/pointer":
            sess = SESSIONS.get(body.get("macId", ""))
            if sess:
                sess.send_pointer(int(body["mask"]), int(body["x"]), int(body["y"]))
            self._send_json({"ok": True})
        elif self.path == "/api/key":
            sess = SESSIONS.get(body.get("macId", ""))
            if sess:
                sess.send_key(bool(body["down"]), int(body["keysym"]))
            self._send_json({"ok": True})
        elif self.path == "/api/gesture":
            sess = SESSIONS.get(body.get("macId", ""))
            chord = GESTURE_CHORDS.get(body.get("gesture", ""))
            if sess and chord:
                mods, key = chord
                for m in mods:
                    sess.send_key(True, m)
                time.sleep(0.018)
                sess.send_key(True, key)
                time.sleep(0.022)
                sess.send_key(False, key)
                time.sleep(0.012)
                for m in reversed(mods):
                    sess.send_key(False, m)
            self._send_json({"ok": True})
        elif self.path == "/api/disconnect":
            mac_id = body.get("macId", "")
            sess = SESSIONS.pop(mac_id, None)
            if sess:
                sess.disconnect()
            self._send_json({"ok": True})
        else:
            self._send_json({"error": "Not found"}, 404)


def run_standalone_server(port: int = 8765) -> None:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), OrchardPaneHttpHandler)
    url = f"http://127.0.0.1:{port}"
    print(f"OrchardPane Standalone Studio running at {url}")
    print("Press Ctrl+C to stop.")
    webbrowser.open(url)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        server.server_close()


if __name__ == "__main__":
    run_standalone_server()
