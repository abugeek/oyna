# Task 24 — Apple High-Quality Codec Fast Path & Honest Wire Telemetry

## Objective

Live testing against a real macOS Screen Sharing host (Windows → Mac mini over LAN) exposed
two separate problems behind the "130+ Mbps and still laggy" report:

1. **The viewer negotiated an expensive encoder.** For Apple hosts the client advertised
   `ZRLE` first, so `screensharingd` always picked ZRLE — its slowest encoder for still
   images. At 1920×1080 on this LAN that produced ~33 Mbps of wire traffic and 19–33 FPS,
   while Apple's own client uses the `0x3ea` still-image codec over the shared zlib
   pipeline for its "High Quality" tier.
2. **The displayed "Bandwidth" was not network usage.** `StreamingMetrics.bandwidth_kbps`
   measures *decoded RGBA pixel throughput* (≈160–220 Mbps for 1080p at 40 FPS). Presenting
   that as bandwidth made an efficient stream look like a 130+ Mbps connection.

## Changes

### 1. Apple fast path — `0x3ea` instead of ZRLE (`crates/rfb-protocol`)

- New `Encoding::AppleRgb565 = 0x3ea` in `encodings.rs`.
- Apple servers are now advertised `[0x3ea, Zlib, CopyRect, Raw]` plus the pseudo
  encodings. ZRLE is deliberately **omitted**: with ZRLE in the list the server always
  chooses it, and its encoder is the bottleneck. (Oyna hosts still get
  `OynaXorZstd` + ZRLE; generic VNC servers keep the RFC 6143 list.)
- `decoder.rs` decodes `0x3ea` over the same persistent zlib stream Apple shares with
  `0x06`/`0x3e8`/`0x3e9` (u32 length prefix + deflate, 2 bytes per pixel). Framing is
  strict: a rectangle that does not decode to exactly `w × h × 2` bytes is rejected.

### 2. Verified on-wire pixel layout (`apple_rgb565_to_rgba`)

Apple documents `0x3ea` as "16-bit RGB 5-6-5", but the wire layout is **not** the textbook
packing. It was derived empirically: a full 1920×1080 `0x3ea` frame was captured, the same
screen was captured losslessly through ZRLE, and the mapping was fitted over 321,500 flat
regions where both images are constant:

- the 16-bit word is stored little-endian; interpret the two bytes **big-endian**;
- **R = bits 14..=10, G = 9..=5, B = 4..=0** (five bits each); bit 15 is unused (never set
  in any observed frame);
- expand 5 → 8 bits by bit replication.

Mean absolute error against the lossless reference: **3.6/255 per channel** — the 5-bit
quantization floor — versus **28/255** for textbook 5-6-5.

Matched samples from the live session (rendered by the app vs. the raw wire word):

| Content | True colour (ZRLE) | Wire bytes | Decoded |
| :--- | :--- | :--- | :--- |
| White card | 255, 255, 255 | `7F DF` | 255, 247, 255 |
| Google dark page | 40, 82, 149 | `15 52` | 41, 82, 148 |
| VS Code background | 30, 30, 30 | `0C 43` | 24, 16, 24 |
| Near-black | 10, 10, 10 | `04 01` | 8, 0, 8 |

### 3. Honest telemetry (`crates/oyna-stream`, `src-tauri`, `ui`)

- `CountingReader` wraps the socket read half and counts every received byte;
  `RfbReader::wire_bytes()` exposes the total.
- The reader loop records the byte delta for **every** server event (frames, clipboard,
  bell, pong), so non-frame traffic is attributed instead of dropped.
- `StreamingMetrics.network_kbps` = real socket bytes/s (wire); `bandwidth_kbps` stays as
  decoded pixel throughput. The telemetry overlay now labels them **Network (Wire)** and
  **Pixel Throughput**, and the viewport HUD shows `… Mbps net`.
- `flush_metrics_if_due` is shared by frame arrivals and wire traffic, and the new
  `StreamEngine::tick()` is called from the metrics IPC command so FPS and throughput
  **decay to zero** when the remote screen goes quiet instead of freezing at the last
  value.

## Verification

- `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo test --workspace`
  green (new: three `0x3ea` decode vectors, one telemetry idle-decay test).
- `npm run typecheck` + `npm run lint` clean.
- Live Windows → macOS (LAN, 1920×1080, actively updating screen), via the UI Connect flow:
  - `0x3ea` session: **37–44 FPS**, **6.2–7.5 Mbps wire**, RTT 1.5 ms, decode
    0.001–0.16 ms.
  - Same link with the old ZRLE negotiation: ~33 Mbps, 19–33 FPS → roughly **4.5–5×
    less wire traffic** at a higher frame rate.
  - Colour check: macOS traffic lights sample as (231–235, 90–100, 77–88) ≈ `#FF5F57` and
    (248, 180–201, 0–29) ≈ `#FEBC2E`; previously the red channel decoded at half intensity
    and the yellow's blue channel collapsed to 0.
  - Telemetry panel shows `NETWORK (WIRE) 4.46 Mbps` next to `PIXEL THROUGHPUT
    161.07 Mbps`, matching the intended split.
- Debug instrumentation (`AppleProbe`, the composited-frame dump, the `apple_probe` example)
  and all `.tmp` analysis artifacts were removed before commit.

## Follow-ups

All three near-term follow-ups were completed in
[Task 25](../25-apple-codec-renegotiation-and-telemetry-accuracy/IMPLEMENTATION_PLAN.md):

- `0x09` (FramebufferUpdate push mode) — **tested, not enabled**: the daemon ignores the
  arming on the unencrypted standard-RFB path, so suppressing requests starves the stream.
- Re-send `SetEncodings` when the quality preset changes — **done** (`UltraText` negotiates
  bit-exact 32-bit zlib, other tiers keep `0x3ea`), including the inflate-reset logic for
  Apple's codec switch.
- Report the **negotiated** encoding in telemetry — **done** (`active_encoding` +
  `transport` in `StreamingMetrics`, shown in the overlay).
- `0x3f3` Multi-Variant DCT for weak links, and the HEVC/QUIC media path for
  Moonlight-class motion.
