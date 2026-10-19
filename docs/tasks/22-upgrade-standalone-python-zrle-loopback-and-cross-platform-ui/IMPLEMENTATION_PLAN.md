# Task 22: Upgrade `orchardpane_standalone.py` with Self-Connection Loopback Guard, Full ZRLE Palette (`2..=16`, `130..=255`) + `CopyRect` Decoding, and Cross-Platform UI

## 1. Objective
Bring the zero-dependency standalone Python edition ([`orchardpane_standalone.py`](../../../orchardpane_standalone.py)) up to parity with the fixes applied to the Rust/Tauri core so users running `python orchardpane_standalone.py` never hit the Mirror Effect bug, ZRLE/CopyRect stream desynchronization, or macOS-only keyboard/gesture limitations.

---

## 2. Root-Cause Audit

### 2.1 Missing Self-Connection Loopback Guard & Incomplete Local IP Filtering (`orchardpane_standalone.py` L289–293, L498–513)
- In [`orchardpane_standalone.py`](../../../orchardpane_standalone.py) (lines 498–513), `scan_lan_for_macs()` only checks `if ip == local_ip:` against a single UDP socket IP rather than all local NIC addresses (`socket.gethostbyname_ex(socket.gethostname())[2]`), and `MacRfbSession.connect()` (lines 289–293) does **not** check `sock.getsockname()[0] == sock.getpeername()[0]` or `127.0.0.1` / `::1`.
- Connecting to the local machine's own IP in the standalone script triggers the infinite "Mirror Effect" feedback loop.

### 2.2 Stream Desynchronization on `CopyRect (1)` and ZRLE Palette Subencodings (`2..=16`, `130..=255`) (`orchardpane_standalone.py` L337, L405–431, L446–495)
- In `MacRfbSession.connect()` (line 337), the client sends `encs = [16, 6, 1, 0, -223]`, advertising `CopyRect (1)`.
- However, `_reader_loop()` (lines 405–431) only handles `enc == 0`, `6`, `16`, and `-223`! If a server sends a `CopyRect (1)` rectangle (4 bytes: `src_x, src_y`), `_reader_loop()` leaves those 4 bytes unread in the TCP stream, immediately corrupting all subsequent frame headers!
- Furthermore, `_decode_zrle_py()` (lines 446–495) only handles `sub == 0` (raw), `sub == 1` (solid), and `sub == 128` (plain RLE). When a VNC server or OrchardPane Host sends `sub in 2..=16` (packed palette) or `sub in 130..=255` (palette RLE), `_decode_zrle_py` fails to advance `pos` past the tile data, corrupting the rest of the rectangle!

### 2.3 Hardcoded macOS Keymap, Missing Windows/Linux Gestures & Missing Disconnect Button (`orchardpane_standalone.py` L584–589, L702–748)
- `STANDALONE_HTML` hardcodes `ControlLeft: 0xFFE7` (`Meta_L`) with no `Ctrl <-> ⌘` toggle, only shows macOS gestures in the header, and has no `"Disconnect"` button or `/api/disconnect` endpoint.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Add Multi-NIC Local IP Exclusion & Socket Loopback Guard (`orchardpane_standalone.py`)

1. Add a helper `get_local_ips() -> set[str]` in [`orchardpane_standalone.py`](../../../orchardpane_standalone.py) that collects `"127.0.0.1"`, `"::1"`, `"localhost"`, the UDP `8.8.8.8` primary IP, and all IPs from `socket.gethostbyname_ex(socket.gethostname())[2]`.
2. In `scan_lan_for_macs()`, skip any `ip in local_ips`.
3. In `MacRfbSession.connect()`, immediately after `socket.create_connection`:
   ```python
   local_ip = sock.getsockname()[0]
   peer_ip = sock.getpeername()[0]
   if local_ip == peer_ip or peer_ip in get_local_ips():
       sock.close()
       raise PermissionError(
           f"Self-connection blocked ({peer_ip}) to prevent an infinite screen-mirroring loop."
       )
   ```

### Step 3.2: Implement `CopyRect (1)` and Full RFC 6143 ZRLE Subencodings (`2..=16`, `130..=255`) (`orchardpane_standalone.py`)

1. In `_reader_loop()` (`orchardpane_standalone.py` L405–431), add `elif enc == 1:`:
   ```python
   elif enc == 1:
       src_x, src_y = struct.unpack(">HH", self._recv_exact(4))
       batch.append({
           "copyRect": True,
           "x": x, "y": y, "w": w, "h": h,
           "srcX": src_x, "srcY": src_y,
       })
   ```
   And in the frontend JS loop (`L661–666`), if `r.copyRect` is true, copy the region on `<canvas>` using `ctx.drawImage(canvas, r.srcX, r.srcY, r.w, r.h, r.x, r.y, r.w, r.h)`.
2. In `_decode_zrle_py(data: bytes, width: int, height: int) -> bytes` (`L446–495`), add support for:
   - `2 <= sub <= 16` (Packed Palette: read `sub` 3-byte BGR CPIXELs into `palette`, then unpack `1`, `2`, or `4` bits per pixel per row with row byte-alignment).
   - `130 <= sub <= 255` (Palette RLE: read `sub - 128` 3-byte BGR CPIXELs into `palette`, then decode single pixels `idx < 128` and runs `idx & 0x80` with multi-byte `255` run-length continuation).

### Step 3.3: Add Disconnect Endpoint, `Ctrl <-> ⌘` Toggle & Cross-Platform Gestures (`orchardpane_standalone.py`)

1. Add `"WinTaskView": ([0xFFEB], 0xFF09)`, `"WinShowDesktop": ([0xFFEB], 0x0064)`, `"WinLock": ([0xFFEB], 0x006C)`, and `"CtrlAltDel": ([0xFFE3, 0xFFE9], 0xFFFF)` to `GESTURE_CHORDS`.
2. Add `POST /api/disconnect` in `OrchardPaneHttpHandler.do_POST` to call `sess.disconnect()` and remove `macId` from `SESSIONS`.
3. In `STANDALONE_HTML`, add a `"Disconnect"` button, a `"Ctrl <-> ⌘ Swap"` toggle button, and Windows/Linux gesture buttons (`Task View`, `Desktop`, `Lock`).

---

## 4. Verification Criteria
1. Run `python -m py_compile orchardpane_standalone.py` to verify zero syntax errors.
2. Run a quick inline Python unit test verifying `_decode_zrle_py` on subencodings `0`, `1`, `2` (packed palette), `128` (plain RLE), and `130` (palette RLE).
3. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `npm run typecheck && npm run lint && npm run build` in `ui/` to ensure all workspace checks remain 100% green.
