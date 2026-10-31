# 07 — Sharp text when still, and recovery without full key frames

Decision: D5 in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: S4; plan 09 M5 (Rust Mac host) for M2–M3; 03-M1 (protocol) for M3; 03-M3 (viewer) for viewer acks.
M1 is a bug fix allowed in the frozen Swift host for interim daily use, and is
made the same way in the Rust port right after its parity pass (09 Q1).

## Goal

When the Mac's screen stops changing, text becomes sharp within 0.5 s and the
link goes almost quiet (< 100 kbps). When packets are lost, the picture recovers
with a small frame instead of a large key frame, so weak Wi-Fi does not freeze.

**User-visible outcome:** scrolling text is readable the moment it stops;
leaving the session idle costs almost nothing; a lost packet causes no visible
stall longer than 200 ms at 3% loss.

**Non-goals:** delay-based congestion control and FEC tuning (Phase 2); QUIC;
lossless tile refinement (`crates/orchard-stream` text tiles); 4:4:4 chroma;
HDR; game-mode tuning; the Android and iOS hosts.

## Current state (verified)

- **Mac encoder** (`macos-host/Sources/OrchardPaneHost/Encoder.swift`):
  `RealTime = true`, `AllowFrameReordering = false`,
  **`AllowTemporalCompression = false`** (line 225, commented as "no temporal
  layers"; Apple documents this key as "key frames only" when false),
  `MaxFrameDelayCount = 0` with the low-latency encoder,
  `MaxKeyFrameInterval = fps × 10` and `10 s`, constant quality 0.72 with
  `DataRateLimits` (macOS 27), VBR fallback. Key frames detected from
  `kCMSampleAttachmentKey_NotSync`; parameter sets prepended on key frames
  (`parameterSetLayout(includeSets: isKeyframe)`). `requestKeyframe()` forces an IDR.
- **Mac capture** (`Capturer.swift`): only `SCFrameStatus.complete` frames are
  forwarded (line ~118); a still screen produces no frames, so nothing is sent
  and nothing gets refined. `FramePacer.swift` (`--steady-cadence`) can repeat
  the newest frame from a pixel-buffer pool.
- **Windows host** (`crates/windows-host/src/capture.rs`): NVENC GOP =
  `fps × 2` (line ~931), forced IDR on request; patched `nvenc` crate in
  `third_party/nvenc` (force-IDR fix). No intra-refresh, LTR or reference invalidation.
- **Viewer recovery:** NACK every 2 ms, feedback every 100 ms, ping every 1 s
  (`stream_client.rs` lines 71–72, 1628); keyframe request (control 1) after an
  unrecoverable frame.
- **ABR:** `crates/orchard-transport/src/abr.rs`; `idle_reports_do_not_step_resolution` test exists.
- **Audio:** Opus 48 kHz stereo at 192 kbps (`crates/windows-host/src/opus.rs`
  `DEFAULT_BITRATE_BPS`, "same target as the macOS host"); no DTX/silence suppression found.
- No measurement exists for "sharp within 0.5 s" or idle bitrate (the
  2026-10-29 record notes an idle sample was not controlled).

## Design

### M0 — Measurement harness (first, no product change)

- **Idle traffic:** a still desktop for 60 s after 5 s of motion; count every
  byte on the session's TCP and UDP ports with `pktmon` on Windows (or a
  `tcpdump` on the Mac), audio on and off. Report kbps over the last 50 s.
- **Sharp within 0.5 s:** `scripts/text-sharpness/` workload page (black text
  at 11/13/16 px on white, scrolled by a script, then stopped at a timestamp
  shown in a corner QR/digits). The host saves the captured source frame at stop
  (`--dump-frame-on-idle`, debug only); the viewer saves presented frames with
  their PTS (existing `save_debug_frame` path in Tauri; WinUI debug key). A
  Python script computes SSIM on a fixed text crop between the source and each
  presented frame and reports the time from stop to SSIM ≥ 0.98.
- **Freezes and recovery:** `scripts/latency-flash.ps1` + presented-frame
  timestamps; freeze = gap > 200 ms between distinct presented frames under
  `clumsy` 3% random loss, and time to first good frame after a 1 s full drop.
- Output CSV into `docs/verification/data/phase-1/`.

### Spike S4 (1 day, Mac mini M4)

1. Count key frames with `AllowTemporalCompression` false vs true (everything
   else unchanged) at 1440p60 on a scrolling page; bitrate and quality (SSIM).
2. With the low-latency encoder spec, set `kVTCompressionPropertyKey_EnableLTR`
   for H.264 and for HEVC; check `kVTSampleAttachmentKey_RequireLTRAcknowledgementToken`
   appears, that `kVTEncodeFrameOptionKey_AcknowledgedLTRTokens` and
   `kVTEncodeFrameOptionKey_ForceLTRRefresh` produce a small non-IDR recovery frame.
3. Does changing `ConstantQualityFactor` mid-session take effect on the next frame?

### M1 — Fix the encoder (if S4 confirms key-frames-only)

`AllowTemporalCompression = true`, keep no reordering and `MaxFrameDelayCount = 0`
(no B-frames, no latency added). Key frames only on request, at session start,
and every 10 s → raise to 60 s once LTR (M3) lands. Tag colour explicitly
(owner decision: sRGB everywhere in Phase 1): primaries and matrix
`ITU_R_709_2`, transfer function sRGB (`kCVImageBufferTransferFunction_sRGB`,
VUI transfer characteristics 13), video range; ScreenCaptureKit is asked for
sRGB (`SCStreamConfiguration.colorSpaceName = kCGColorSpaceSRGB`) so P3 Mac
displays are converted by the display hardware; the viewer's video processor
uses the matching colour space (plan 04).

### M2 — Still-screen refinement (Rust engine, Mac backend first)

- `StillDetector` (`crates/host/src/still.rs`): marks "still" when no `.complete` frame for 150 ms
  (ScreenCaptureKit delivers `.idle` status in that case; the detector also
  treats `.idle` callbacks as a signal).
- On still: re-encode the **cached last pixel buffer** (retained from the last
  `.complete` frame; one buffer, no copy) once as a P-frame with the quality
  factor raised to 0.92, then restore 0.72. If S4 step 3 shows the factor
  cannot change per frame, send a key frame at 0.92 instead, paced over 40 ms
  (acceptable because the screen is still and the link is idle).
  Then stop encoding until the next change.
- At most one refinement per still period; cancelled if a change arrives first.
- Flag `--refine` (default on after rig pass); capability JSON
  `"refine": true` for diagnostics only (no viewer action needed).
- **Idle budget:** after refinement, the only traffic is: viewer ping 1/s,
  feedback 10/s (~28-byte payload), host timing/pong, audio. Audio: send
  nothing while the captured audio is digital silence for ≥ 200 ms (the host
  checks peak level per 20 ms frame), resume immediately; the viewer's jitter
  buffer treats the gap as silence (verify `opusAudio.ts`/plan 04 player handle
  a PTS gap). Feedback drops to 1/s when no video frame arrived in the last
  second (viewer change, additive).
- **ABR:** reports covering an idle interval carry `frames = 0`; the ABR keeps
  its target and does not step up or down (existing idle test extended to cover
  the refinement frame's burst).

### M3 — Loss recovery with LTR (Mac, H.264 first)

- Capability JSON `"ltr": {"version": 1}` when S4 step 2 passed for the
  negotiated codec.
- The host keeps a map from frame PTS to the LTR token VideoToolbox attached
  (`RequireLTRAcknowledgementToken`); no token goes on the wire. On UDP
  sessions the viewer sends the **already reserved, unused OPV2 type 7
  `LtrAck`** (`crates/orchard-transport/src/packet.rs`) carrying the frame id
  and PTS, at most 10/s; on TCP-only sessions it sends **OPV1 control command
  24 `LTR_ACK`** (value = low 32 bits of the frame's PTS in µs). The host turns
  the PTS back into a token.
- On an unrecoverable frame the viewer sends control 1 (request keyframe) as
  today; a host with LTR enabled answers with `ForceLTRRefresh` +
  `AcknowledgedLTRTokens` (a P-frame referencing the last acknowledged frame)
  and parameter sets prepended, and falls back to an IDR if no token was
  acknowledged within 1 s.
- Control 24 is sent only after the `ltr` capability (the Swift host ignores
  unknown control commands, but the gate keeps it explicit). Parsed in
  `crates/protocol`, handled in `crates/host`, applied by the VideoToolbox
  backend in `crates/host-macos` and by NVENC in `crates/windows-host`.

### M4 — Windows host: intra-refresh and reference invalidation (flag)

`--intra-refresh`: NVENC `enableIntraRefresh = 1`, `intraRefreshPeriod = fps`,
`intraRefreshCnt = fps / 4` (a refresh wave every second spread over 250 ms),
infinite GOP, `repeatSPSPPS = 1`; on loss, `nvEncInvalidateRefFrames` for the
lost frame's timestamp when the encoder reports `NV_ENC_CAPS_SUPPORT_REF_PIC_INVALIDATION`,
else an intra-refresh wave instead of an IDR. Verify the `third_party/nvenc`
wrapper exposes these fields; patch it there (documented in `PATCHES.md`) if not.

### M5 — ABR and idle interplay, final numbers

Run the M0 harness for both hosts with features on/off; tune refinement delay
(100/150/250 ms) and quality (0.88/0.92/0.95) against the 0.5 s target and the
bytes spent; record in the phase report.

### Failure and recovery

- Refinement frame lost on UDP → NACK/FEC as for any frame; if unrecoverable,
  the viewer's keyframe request gets an LTR refresh or IDR; the still screen
  stays sharp after it.
- LTR acks lost → host falls back to IDR after 1 s without an acknowledged token.
- Encoder rejects a property → log once, feature off for the session, capability not advertised.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M0 | Harness: `scripts/text-sharpness/{workload.html, ssim.py}`, `scripts/idle-traffic.ps1`, host `--dump-frame-on-idle` (debug) | Script self-test on recorded fixtures | Baseline numbers for current hosts recorded |
| S4 | Spike as above | n/a | Record |
| M1 | Encoder temporal compression fix + colour tags | `--encodetest` key-frame count (new `--report-keyframes`) | Bitrate and SSIM before/after on the workload |
| M2 | `StillDetector`, refinement pass, audio silence suppression, feedback 1/s when idle | Unit: detector timing with injected clock; feedback cadence | Sharp ≤ 0.5 s; idle < 100 kbps with audio on |
| M3 | LTR on Mac + `LTR_ACK` (control 24) in `crates/protocol`, `crates/host`, `crates/viewer` | Protocol vectors; viewer ack rate limit; PTS→token map test | 3% loss: no freeze > 200 ms; recovery frames ≤ 1/5 of IDR size |
| M4 | NVENC intra-refresh/RPI behind `--intra-refresh`; the same flag drives AMF and oneVPL once 09 M8 lands | Unit: config builder; `#[ignore]` hardware test | Windows host → Mac/Honor viewer at 3% loss |
| M5 | Tuning and phase report numbers | n/a | All quality-target rows filled |

## File map

New: `crates/host/src/{still.rs, refinement.rs, ltr.rs, audio_silence.rs}` (shared by both hosts);
`crates/protocol/src/ltr.rs`; `scripts/text-sharpness/{workload.html, ssim.py, README.md}`;
`scripts/idle-traffic.ps1`; `docs/verification/phase-1-spike-videotoolbox.md`.

Modified: `macos-host/.../Encoder.swift` (M1 only: temporal compression and
colour tags in the interim Swift host); `crates/host-macos/src/{encoder.rs,
capture.rs}` (temporal compression, colour tags, LTR options, quality bump,
idle signal, retained last buffer); `crates/host/src/{session.rs, capabilities.rs}`
(refinement scheduling, control 24); `crates/windows-host/src/capture.rs`
(intra-refresh config);
`third_party/nvenc` (only if fields are missing) + `PATCHES.md`;
`crates/viewer/src/*` (LTR acks, idle feedback cadence; off for Tauri, which gets bug fixes only).

## Test plan

- Unit: as listed; `cargo test --workspace --exclude orchardpane-tauri`.
- Hardware: Mac mini → Windows PC (WinUI and Tauri), Ethernet, 5 GHz, throttled 2.4 GHz.
- Measure against targets: text sharp within 0.5 s; idle < 100 kbps; no freeze
  > 200 ms at 3% random loss; picture back ≤ 300 ms after a 1 s drop; host CPU
  < 5% at 1440p60 (refinement must not add sustained load); latency ≤ 35 ms
  glass to glass unchanged.

## Compatibility and rollback

Encoder changes are invisible on the wire (OPV1/OPV2 carry the same access
units; old viewers decode P-frames already, they receive them from the Windows
host today). Control 24 and the `ltr`/`refine` capability keys are additive and
gated. Audio gaps: older viewers must tolerate a PTS gap — check Tauri
(`opusAudio.ts`), iOS and Android players in M2 before turning the gate on by
default; keep it per-viewer behind the hello audio mode if any fails.
Rollback: flags off; M1 can be reverted alone.

## Risks

- VideoToolbox LTR may be H.264-only or need the low-latency encoder, which
  rejects constant quality (`Encoder.swift` already retries without it) → LTR
  only where supported; HEVC keeps IDR recovery with a paced send.
- Raising quality mid-session may not apply per frame → key-frame refinement fallback.
- Silence gating breaks an older player → per-viewer gate.

## Open questions / decisions for the user

Decided (2026-10-31): the default Windows ← Mac codec (H.264 + LTR vs HEVC) is
chosen from the M5 measurements.
Decided (2026-10-31): "sharp" = SSIM ≥ 0.98 on a text crop against the host frame.
