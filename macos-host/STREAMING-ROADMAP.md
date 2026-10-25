# OrchardStream: competitive streaming roadmap

This document records what the current host does, how it compares with
Moonlight/Sunshine and RustDesk-class tools, and the concrete work needed to
close the remaining gaps. It is deliberately honest about what is measured and
what is still a plan.

## Current baseline

Measured on an Apple silicon Mac mini over 5 GHz Wi-Fi, with a Windows
2560x1440 client. The test scene is a 1440p60 desktop/text probe: a detailed
photo, 13 px monospace text, a moving gradient tile and a ticker.

**These are software-path baselines.** VideoToolbox's low-latency HEVC
specification selected the software encoder and rejected CQ, so the CQ rows
used average-bitrate control. The host now retries the AVE hardware encoder to
preserve CQ; re-run the probe on that path before comparing.

| Mode | Host | Viewer | Bitrate |
| --- | --- | --- | --- |
| 1440p60 HEVC, CQ 0.72 (default) | 56-58 fps | 57-58 fps decoded | 0.7-5 Mbps |
| 1440p60 HEVC, CQ 0.84 (Sharp) | 55-58 fps | 56-58 fps decoded | 1-2 Mbps |
| 1440p30 HEVC, CQ 0.72 | 29-30 fps | 31 fps decoded | 0.4-3.4 Mbps |
| 1440p60 HEVC, VBR 20 Mbps | 56-61 fps | 58 fps decoded | 18-20 Mbps |
| 1080p60 H.264, VBR | 57-59 fps | 54-58 fps decoded | 5-8 Mbps |

### Preliminary locked-desktop high-refresh probe (2026-10-21)

The Mac was at the lock screen, so this probe cannot measure game content. A
Mac-side `CGWarpMouseCursorPosition` loop ran at **120.03 fps** and the host was
started with `--show-cursor`; only the cursor changed. It measures
capture/encode/transport cadence and is a useful upper-bound check, not a
desktop/game benchmark.

| Requested mode | Host encoded | Viewer decoded | Bitrate |
| --- | --- | --- | --- |
| 1440p120 HEVC, CQ 0.72 | 109-110 fps | ~110 fps | ~55 Mbps |
| 1440p120 HEVC, CQ 0.60 | 109-110 fps | not sampled | ~55 Mbps |
| 1080p120 HEVC, CQ 0.72 | 109-110 fps | 110-114 fps | ~14 Mbps |
| 1080p120 H.264, CQ 0.72 | 107-111 fps | not sampled | ~54 Mbps |
| 1440p90 HEVC, CQ 0.72 | ~80 fps | 80 fps | 33-40 Mbps |

All rows used the AVE hardware encoder, an 80 Mbps ceiling and a 120 Hz display
mode. Caveats:

- The 120 fps target capped near **110 fps** across HEVC and H.264, 1080p and
  1440p, and CQ 0.60 and 0.72. That points at capture/WindowServer cadence (or
  the locked screen) rather than codec, resolution or bitrate. Repeat on an
  unlocked desktop before optimizing the encoder or transport.
- A 90 fps request on this 120 Hz panel delivered **80 fps**. The panel exposes
  only 60/120/144 Hz modes, so 90 fps is a 3:4 cadence rather than a native
  mode. Add a native 90 Hz mode path or document 90 fps as approximate on
  120/144 Hz panels.
- Bitrate here is cursor-only content and is not comparable to a game. H.264
  needed far more bits than HEVC for this scene (54 vs 14 Mbps at 1080p120),
  so HEVC remains the preferred codec.

What is already in place:

- ScreenCaptureKit capture in video-range NV12, changed frames only.
- VideoToolbox HEVC Main or H.264 High, hardware accelerated, 4:2:0.
- Low-latency encoder specification, `MaxFrameDelayCount = 0`, no frame
  reordering, no temporal layers.
- Content-adaptive constant quality (CQ) by default, with a hard bitrate
  ceiling and per-session Efficient/Balanced/Sharp targets.
- Selectable 30/60/90/120/144 fps. With the viewer's **Match Mac refresh**
  option, the host applies a persistent display mode at the requested refresh
  before capture and reports the actual negotiated rate.
- 10-second keyframes, in-band VPS/SPS/PPS, immediate keyframe request.
- Bonjour discovery and auto-connect, persisted settings.
- A single TCP connection carries video, mouse, keyboard, control and ping.
- Local (client-drawn) cursor, so pointer movement has no encode/decode delay.
- The original RFB path on port 5900 is untouched.

Known limits:

- The default compatibility path is TCP: reliable and ordered, so a lost packet
  stalls every later frame and the encoder callback writes synchronously. The
  viewer can opt into OPV2 UDP, which adds FEC, NACK, pacing, a bounded sender
  queue, and receiver-report ABR while keeping the TCP control channel.
- The beta stream has no authentication or encryption. It is suitable for a
  trusted LAN only.
- No audio, clipboard, file transfer, HDR, 10-bit or 4:4:4 in the stream yet.
- VideoToolbox does not expose reference-frame invalidation (RFI) or
  intra-refresh, so loss recovery relies on keyframes.
- The locked-desktop cursor probe capped at ~110 fps for a 120 fps request and
  delivered ~80 fps for a 90 fps request on a 120 Hz panel. Real desktop/game
  content is still unmeasured; the 90 fps option needs a native 90 Hz mode to
  be exact. 1080p120 and 1440p90 remain the safer encoder-load targets, but do
  not assume the requested rate until the unlocked benchmark confirms it.
- On macOS 27/M4, VideoToolbox's low-latency HEVC specification selects the
  software encoder at every tested frame rate, and that encoder rejects constant
  quality. The host detects the rejection and retries the AVE hardware encoder
  without low-latency rate control, trading `MaxFrameDelayCount` for hardware
  throughput and CQ. The current hardware-CQ path needs a fresh glass-to-glass
  latency measurement once the desktop is unlocked.

## What the leaders do

### Moonlight / Sunshine

Moonlight is a game-streaming client built around low latency and lossy
networks. The parts worth copying:

- **UDP media with ENet-style reliability where needed.** Video is not forced
  through a reliable ordered stream.
- **Reed-Solomon FEC.** Sunshine's default `fec_percentage` is 20%; parity
  packets let the client recover small bursts without a round trip.
- **NACK / retransmission and IDR-on-loss.** A missing reference frame triggers
  a retransmit or a keyframe request instead of waiting for TCP.
- **A small jitter buffer.** Moonlight-common-c uses a 10 ms RTP queue delay and
  a 2048-packet receive buffer, not an unbounded queue.
- **Reference-frame invalidation (RFI).** The encoder can mark later frames as
  independent of a damaged reference, avoiding a full IDR. Sunshine/NVENC
  exposes this; VideoToolbox does not.
- **Pacing and bitrate control.** Video is paced, and the client/server adapt
  the encoder to the measured link.
- **Minimum-FPS behavior.** If no new frame is available, the client repeats
  the last frame rather than stalling the compositor.
- **Audio and input** are first-class: Opus audio, gamepad, and low-latency
  input over the same session.

Moonlight is optimized for games (high motion, HDR, 10-bit, surround audio).
OrchardPane's advantage is a native macOS capture/encode host with a very
efficient desktop codec path and no GPU-vendor lock-in.

### RustDesk

RustDesk competes on reach and convenience rather than raw game streaming:

- H.264/H.265/VP8/VP9/AV1 choices, adaptive bitrate, and a desktop-first
  quality policy.
- Direct IP connections plus a rendezvous/relay service for NAT traversal.
- Authentication, encryption, address book, file transfer, clipboard,
  multi-monitor, and cross-platform clients.
- A mature installer/update story and a hosted or self-hosted relay.

The takeaway is not to copy its video pipeline, but to match its **connection
and security experience**: pairing, identity, relay/NAT traversal, and
first-run setup. OrchardPane already has the better macOS-native encoder and
LAN discovery; it needs the transport and trust layer.

### Apple's stack

- ScreenCaptureKit gives efficient, permissioned capture and can deliver audio
  and HDR content.
- VideoToolbox gives hardware HEVC/H.264 with a low-latency rate-control
  specification (available since macOS 11.3) and constant quality on macOS 27.
- WebCodecs on Windows decodes Annex-B H.264 everywhere; HEVC needs the Windows
  HEVC video extension. That is why H.264 fallback is mandatory.
- VideoToolbox's public API does not expose RFI/intra-refresh. Main10, Main444
  and H.264 High 4:4:4 can be prepared, but real encode/decode support across
  Windows GPUs is unverified, so 4:2:0 remains the safe default.

## Gap analysis and plan

### 1. UDP transport with FEC, NACK and pacing (implemented, opt-in)

**Status:** the OPV2 core and runtime are implemented in
`crates/orchard-transport`, linked into the Swift host through the `COPV2`
static-library target, and selectable in the viewer. The wire format is a
40-byte OPV2 header rather than the 12-byte sketch below; NACKs and feedback
stay on TCP. Measured on the 5 GHz test link at 1440p120 with the low-latency
profile: 120 decoded / 120 shown, 0 drops, p95 receive-to-draw 19 ms, and
0 pings over 20 ms. The remaining items below are future tuning.

Replace the video path with a hybrid transport:

- Keep TCP for the handshake, input, control and authentication.
- Send video as RTP-like UDP packets: 12-byte header (sequence, timestamp,
  SSRC), payloads under 1200 bytes to avoid IP fragmentation.
- Add a 10 ms jitter buffer and a bounded receive queue (drop oldest non-key
  frames, never block the decoder).
- Reed-Solomon FEC over blocks of ~10 data packets plus 2 parity packets
  (roughly Sunshine's 20% overhead), with a 100 ms retransmit cache.
- NACK missing packets; if a reference frame is unrecoverable, request an IDR
  and repeat the last good frame until it arrives.
- Pace at ~1.2x the target bitrate with a token bucket; avoid bursts that fill
  Wi-Fi queues.
- Congestion control: use RTT, one-way delay trend, loss and decoder queue
  depth to adjust the bitrate with hysteresis (for example -20% on a deep
  queue or >2% loss, +5% after two stable seconds), bounded by the user's
  ceiling.
- Keep the current TCP mode as a fallback for firewalls and debugging.

Expected result: stable 60 fps at 1-3% Wi-Fi loss where TCP currently stalls,
and lower p95 frame latency under congestion.

### 2. Bounded sender queue and latency budget

The TCP path still writes synchronously. The OPV2 path has landed with:

- A small bounded queue in the Rust sender.
- Drop non-key frames when the queue is full; request a keyframe instead of
  letting latency grow without bound.
- Track capture, encode, send, receive, decode and present timestamps and show
  p50/p95 latency in the overlay.
- Target: under 50 ms on a quiet LAN, under 80 ms on a busy 5 GHz link.

### 3. Loss resilience without RFI

- Shorten the keyframe interval only while loss is detected (for example 1-2 s
  instead of 10 s), then return to 10 s.
- Prefer NACK + FEC for small losses; reserve IDR for unrecoverable reference
  damage.
- Investigate whether a custom slice-based intra-refresh encoder is worth the
  complexity. It is a large project; FEC + short GOPs will cover most home
  Wi-Fi cases first.

### 4. Quality: CQ now, 10-bit/4:4:4/HDR later

- CQ is the default; VBR remains for predictable-average links.
- Expose the CQ target per session (done: 0.60/0.72/0.84).
- Measure VMAF/SSIM and text-crop sharpness at each target before adding more
  knobs.
- 4:4:4 would help colored text, but it raises bitrate and Windows decode
  support is uncertain. Treat it as an experiment with automatic fallback.
- HDR/EDR requires HEVC Main10, an HDR-aware capture path, and an HDR Windows
  canvas; it is a separate milestone, not a flag flip.

### 5. Audio

- Capture system audio with ScreenCaptureKit and encode with Opus (48 kHz
  stereo, 10 ms frames).
- Carry audio on the UDP transport with timestamps and a small jitter buffer.
- Decode with WebAudio and synchronize to video using the same clock.
- Start with system audio; microphone/echo cancellation is not needed for
  desktop control.

### 6. Connection and identity

Already done: Bonjour, auto-connect, saved host/port, QR-free LAN setup.

Next:

- Wake-on-LAN for a sleeping Mac, then auto-connect.
- Pairing code or QR that provisions a per-device key, stored in Windows
  Credential Manager.
- mDNS across VLANs/subnets, IPv6, and a hostname fallback.
- Optional relay for connections outside the LAN, with explicit consent.

### 7. Security

The beta stream is unauthenticated. Before calling it production:

- Pair with a PAKE (for example SPAKE2) or a QR-provisioned pre-shared key.
- Encrypt media and control with TLS 1.3 or Noise; pin the host identity.
- Add per-device revocation, failed-attempt throttling, and a visible
  "who is connected" indicator on the Mac.
- Never expose port 5901 directly to the internet; use the relay or a VPN.

### 8. Packaging and operations

- Ship the Mac host as a signed/notarized `.app` with a menu-bar status item
  and a LaunchAgent/SMAppService so it survives logout and starts at login.
- Keep TCC prompts attributed to the app, not Terminal.
- Windows installer plus signed auto-update; surface host version and codec
  capabilities in the overlay.
- Add structured logs and a diagnostics export (never include credentials).

### 9. Desktop features

Clipboard sync, file transfer, multi-monitor selection, privacy mode, and
session recording are natural follow-ups. They should ride on the control
channel and not complicate the media path.

## Benchmarks to add

1. **Quality:** 1440p60 and 1440p30 at CQ 0.60/0.72/0.84, H.264 fallback, with
   VMAF/SSIM and a 1:1 text crop.
2. **High refresh:** a locked-desktop cursor probe is recorded in *Current
   baseline*; repeat it with a real moving desktop/game scene and, for 90 fps,
   a native 90 Hz display mode. Cover 1080p120, 1440p90, 1440p120 and 1440p144;
   report encoded fps, decoded fps, p95 frame latency and bitrate, and verify
   that input latency does not regress.
3. **Loss:** 0/1/3/5% packet loss and burst loss with `tc netem` or Windows
   `clumsy`; report p50/p95 frame latency, dropped frames and recovery time.
4. **Congestion:** competing download on the same 5 GHz AP; confirm the
   controller lowers bitrate instead of growing latency.
5. **Latency:** glass-to-glass with a high-speed camera or a timestamp HUD;
   use `scripts/latency-flash.ps1` and `scripts/measure-latency.py` per
   `docs/verification/latency-and-fuzz.md` to record p50/p95/max and A/V skew.
6. **Power/CPU:** host CPU and energy per hour at 1440p60 CQ and 1440p120.

## Decisions

- **CQ 0.72 is the default.** The earlier software-path baseline held 57-58 fps
  at 0.7-5 Mbps on the desktop probe, versus 18-20 Mbps for VBR at the same
  frame rate. Re-measure once the AVE hardware-CQ path is benchmarked. VBR
  remains available with `--rc vbr`.
- **TCP remains the working fallback.** The OPV2 UDP/FEC/NACK path is opt-in and
  automatically falls back to TCP when the host does not accept UDP; do not
  remove the reliable path.
- **H.264 fallback is mandatory.** HEVC is preferred when the Windows decoder
  supports it, but H.264 must always work.
- **High refresh is end-to-end.** Do not upsample 60 Hz capture to 120 fps and
  call it 120 fps. The host matches the panel refresh, the encoder runs at the
  negotiated rate, and `helloAck` reports the real rate.
- **CQ wins over low-latency rate control on this runtime.** If the low-latency
  spec selects software HEVC, the host retries the named AVE hardware encoder.
  Average-bitrate software encoding is not an acceptable fallback for a 120 fps
  game stream, even though it happens to sustain 60 fps on the desktop probe.
- **No authentication claims until pairing/TLS ships.** Treat the current beta
  as a trusted-LAN tool.

## References

- Moonlight common protocol and video stream:
  <https://github.com/moonlight-stream/moonlight-common-c>
- Sunshine configuration (`fec_percentage`, `qp`, pacing):
  <https://docs.lizardbyte.dev/projects/sunshine/latest/configuration.html>
- Apple ScreenCaptureKit:
  <https://developer.apple.com/documentation/screencapturekit>
- Apple VideoToolbox:
  <https://developer.apple.com/documentation/videotoolbox>
- RustDesk:
  <https://github.com/rustdesk/rustdesk>
