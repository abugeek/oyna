# Task 25 — Live Apple Codec Renegotiation & Codec-Accurate Telemetry

## Objective

Close the two actionable follow-ups from Task 24 and settle the third:

1. The telemetry overlay reported the *quality preset's preferred media codec* (`H264`,
   "OynaStream (QUIC)") even on an RFB/`0x3ea` session, so it could not be used to
   confirm what the server actually negotiated.
2. The Apple encoding list was fixed at handshake time: choosing **Ultra Text
   (Pixel-Perfect)** kept streaming the lossy `0x3ea` fast path, so the preset meant
   nothing on macOS.
3. `0x09` (`AutoFrameBufferUpdate`) was proposed to remove the request/response round trip
   from the frame loop. It needed to be tested rather than assumed.

## Changes

### 1. Negotiated codec + transport in telemetry (`rfb-protocol`, `oyna-stream`, `src-tauri`, `ui`)

- `FrameDecoder` records the last non-pseudo rectangle encoding (`last_frame_encoding`);
  cursor/size pseudo-rectangles do not overwrite it.
- `encoding_label()` maps wire ids to display names (`Raw`, `CopyRect`,
  `Zlib (lossless)`, `ZRLE`, `Apple 0x3ea (RGB565)`, `OynaXorZstd`).
- `StreamingMetrics.active_encoding` is updated by the session reader on each frame, and
  `SessionHandle::spawn` now sets `StreamingMetrics.transport` from the actual peer
  (`Apple Screen Sharing (RFB 3.889)`, `OynaStream (QUIC)`, or `RFB`).
- The overlay shows the negotiated encoding under **Video Codec** and the real transport
  under **Transport** instead of hard-coded marketing strings.

### 2. Quality presets renegotiate Apple encodings live (`rfb-protocol`, `src-tauri`)

- New `apple_encodings(lossless)` builds the advertised list: `[0x3ea, Zlib, CopyRect,
  Raw]` for the default tier and `[Zlib, CopyRect, Raw]` for the lossless tier, both with
  the cursor/size pseudo encodings.
- `SessionCommand::SetQualityMode` on an Apple host re-sends `SetEncodings` and requests a
  non-incremental full repaint, so the screen is repainted with the new codec immediately.
  `UltraText` maps to bit-exact 32-bit zlib; every other preset keeps `0x3ea`.
- **Deflate context across a codec switch.** Apple sometimes restarts its zlib stream at a
  switch and sometimes continues it. The decoder detects an RFC 1950 header at the first
  rectangle of the new tier: a header means the server restarted (reset the inflate state),
  otherwise the stream continues and the state is preserved. Resetting unconditionally made
  the session die with `deflate decompression error`; header detection makes both
  directions work deterministically (verified over four consecutive switches).

### 3. `0x09` push mode — tested, not enabled (`rfb-protocol`)

- `RfbWriter::send_auto_framebuffer_update()` implements the 16-byte message
  (`type=0x09`, `reserved=0`, `version=1`, `selected_screen=0xffff_ffff`, region) with a
  wire-layout test, and is kept as the primitive the encrypted-protocol path and the
  `0x451` re-arm will need.
- Arming it on the plain standard-RFB path was verified **not** to work: the daemon accepts
  the message but keeps the session request-driven. With requests suppressed the stream
  starved — the only updates that arrived were full-screen repaints pulled by the 3s
  stall watchdog (`1920x1080+0+0`, ≈0.3 FPS, 2–4 Mbps of duplicate traffic). Native Screen
  Sharing reaches push streaming through the encrypted record layer plus
  `SetDisplayConfiguration`, which this client does not implement.
- Consequence: the session stays on the strict one-request-in-flight loop. The method is
  documented as not armed by default so it is not re-enabled by mistake.

## Verification

- `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo test --workspace`
  green (78 tests, +6: encoding tiers, `0x09` wire layout, codec tracking, zlib header
  detection, and both codec-switch inflate paths); `npm run typecheck` + `npm run lint`
  clean.
- Live Windows → macOS (LAN, 1920×1080), via the UI Connect flow:
  - `BalancedAdaptive`: 42–46 FPS, **6.0–7.6 Mbps wire**, decode ≤0.16 ms,
    `active_encoding = Apple 0x3ea (RGB565)`.
  - `UltraText`: switches to `active_encoding = Zlib (lossless)` and stays connected;
    a full-screen lossless repaint bursts to ~23–27 Mbps for the first half second and
    settles around 7–10 Mbps on this mostly-flat desktop.
  - Switching Ultra Text → Balanced → Ultra Text → Balanced four times in a row kept the
    same session (frame counter never reset), no decoder errors, and the overlay/label
    followed the negotiated codec each time.
  - Overlay screenshot: `TRANSPORT Apple Screen Sharing (RFB 3.889)`,
    `VIDEO CODEC Apple 0x3ea (RGB565)`, `44 FPS`, `NETWORK (WIRE) 6.04 Mbps`.
- Temporary diagnostics (session-error dump file, decoder payload dumps, the
  lossless-at-connect switch) were removed before commit; `.tmp` artifacts are gitignored.

## Remaining roadmap

- `0x3f3` Multi-Variant DCT for weak links, and the HEVC/QUIC media path for
  Moonlight-class motion.
- Apple's encrypted record layer (`0x1d` / `0x09` / `0x451` / `0x450`) if push streaming or
  cursor-shape caching is ever needed.
