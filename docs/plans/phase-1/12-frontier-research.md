# 12 — Frontier research: reprojection, beam racing, GPU text layer, super-resolution

Owner decision (2026-10-31): all four ideas are **Phase 1 scope**; Phase 1
closes when they ship. Each starts as a time-boxed prototype with a measurable
go/no-go gate, because none of them has a proven recipe in remote desktop that
we know of. If a gate fails after the listed attempts, the evidence goes to the
owner, who decides whether to keep iterating, ship a reduced form, or drop it;
nothing is shipped that makes the picture worse.
Standard: [../../design/gpu-media-path.md](../../design/gpu-media-path.md).
Dependencies: 03-M7 and 04-M6 (WinUI viewer, D3D11VA), 09-M5/M9 (Rust hosts),
10-M1 (protocol types), 11-M5 (dirty/move rects), 07-M0 (harness).

## R1 — Scroll and drag reprojection ("timewarp" for the desktop)

**Idea.** On scroll or window-drag input, the viewer immediately shifts the
affected region of the last frame on the GPU by the predicted amount, then
replaces it when the real frame arrives. Like VR asynchronous reprojection,
but for 2D desktop motion. Scrolling would feel local even at 30–60 ms RTT.

**Hard parts.** The viewer knows wheel/trackpad deltas, not host pixels; apps
apply their own scroll speed, acceleration and momentum (macOS especially);
the scrolled region is unknown; content uncovered by the shift is not there yet.

**Design sketch.**
- Host computes the actual motion of each frame: Windows Desktop Duplication
  move rects where Windows reports them (no source confirms they appear for
  composited apps such as browsers or VS Code; spike R1-S0 measures it);
  otherwise, and always on the Mac, a GPU block-match on dirty regions between
  consecutive captured frames (compute shader, ≤ 0.3 ms) producing
  `(region, dx, dy)`. ScreenCaptureKit dirty rects include moved regions but
  carry no motion vector.
- New OYN2 type **15 `MotionHint`** (host → viewer, unreliable): frame id,
  regions with their shift, and the input `seq` (plan 10) that caused it.
- Viewer keeps a per-region gain model (pixels per input delta, momentum
  decay) fitted from recent hints; on new scroll input it predicts the shift,
  translates that region of the last frame in the presenter (GPU copy into the
  back buffer: allowed as the composition pass), fills the uncovered strip with
  a subtle edge-extended shade, and presents at once.
- When the real frame for that input arrives, it replaces the prediction;
  mismatches above a threshold disable prediction for that region for 2 s.
- Trust rule (as in Mosh's predictive echo): predict for a region only if its
  last hint is < 500 ms old and its recent predictions matched; otherwise
  wait for the real frame.

**Spike R1-S0 (2 days, first; runs in stage 1 with the other spikes):** log move rects vs dirty rects while scrolling
in Edge/Chrome, VS Code, Word, File Explorer, Settings and Notepad; record the
share of scroll frames with a move rect. Low coverage → the block-matcher is
built for both hosts (HLSL and Metal).
**Prototype (2 weeks):** WinUI viewer ↔ Windows host first, then the Mac host
block-matcher.
**Measure:** scroll input-to-photon (photodiode on a high-contrast scrolling
page), prediction error (SSIM of predicted vs real frame in the region),
visible rubber-banding events per minute (manual + automated); prediction
error in the last 300 ms of momentum scrolls reported separately (viewer and
host apply different momentum models).
**Go:** input-to-photon for scrolling drops by ≥ 1 RTT at 20 ms+ RTT; region
SSIM ≥ 0.92 for ≥ 90% of predictions; fewer than 1 visible correction per
minute of normal reading.
**Then:** milestones R1-M1 protocol + host motion hints, R1-M2 viewer
predictor, R1-M3 Mac block-matcher, all behind `--reproject`.

## R2 — Beam racing and phase lock

**Idea.** Remove the wait between "frame decoded" and "display shows it" on
fixed-refresh displays: (a) the host times capture/encode so frames arrive just
before the viewer's next refresh (phase lock); (b) the viewer presents with
tearing allowed at a moment the raster is just above the changed region, so the
tear line is invisible ("beam racing", known from emulators).

**Hard parts.** Host capture timing follows the host compositor's refresh,
which we cannot phase-shift freely (macOS ScreenCaptureKit, Windows DWM); the
viewer needs the raster position; VRR displays (plan 11 C) already remove most
of the wait, so the gain is for fixed-refresh panels.

**Design sketch.**
- Viewer measures its vblank times (`IDXGIOutput::WaitForVBlank`,
  `GetFrameStatistics` `SyncQPCTime`) and sends them in host clock (existing
  clock sync) in the receiver report. The raster line is estimated from the
  last vblank timestamp and the refresh period; `D3DKMTGetScanLine` is called
  only to calibrate (it is reported to be expensive to poll).
- Host side: where capture phase is controllable (Mac virtual display refresh
  slightly offset from the viewer's so phase drifts into place and then holds;
  Windows IddCx in Phase 2), lock the phase so arrival lands ~2 ms before the
  viewer's vblank; otherwise only measure. The Mac virtual display uses the
  private `CGVirtualDisplay` API, reportedly capped at 60 Hz, so phase lock is
  limited to ≤ 60 Hz viewers until measured otherwise.
- Viewer: with dirty regions known (plan 11 D), present with
  `DXGI_PRESENT_ALLOW_TEARING` when the raster is outside the dirty region,
  else wait for it to pass. Windowed tearing happens only in independent flip;
  a composed WinUI panel stays in composed flip, where DWM never tears. So this
  runs only when PresentMon-style present-mode checks show independent flip
  (expected: full screen), and never under VRR.

**Spike R2-S0 (1 day, first; runs in stage 1):** PresentMon on the WinUI viewer, windowed and
full screen, on NVIDIA/AMD/Intel; record the present mode.
**Prototype (2 weeks):** WinUI on a 60 Hz fixed-refresh monitor, Mac host with
virtual display.
**Measure:** glass-to-glass p50/p95 at 60 Hz fixed; visible tear lines (high-speed camera).
**Go:** (a) phase lock alone: median glass-to-glass at 60 Hz fixed refresh
drops by ≥ 3 ms; (b) raster-aware tearing adds ≥ 1 ms more with no tear
visible in desk use (typing, scrolling, video playback). Each part can ship
on its own.
**Then:** R2-M1 vblank reporting, R2-M2 host phase lock (Mac virtual display),
R2-M3 raster-aware tearing present, behind `--beam-race`.

## R3 — GPU-only lossless text layer

**Idea.** Next to the video stream, send changed text/UI tiles **losslessly**,
encoded and decoded entirely on the GPU with a palette + run-length scheme that
suits screen content (few colours, sharp edges). Text is pixel-perfect on the
very frame it changes, with no CPU pixel work. RDP has lossless text
codecs, but on the CPU; we know of no GPU-only implementation in remote desktop.

**Design sketch.**
- Host compute shader per 32×32 tile inside dirty regions: count distinct
  colours (≤ 16 → candidate), edge contrast (text-like), and build a palette
  plus run-length stream; tiles that do not compress at least 4:1 stay in video.
  Implemented in HLSL (Windows) and Metal (Mac), sharing one bit-exact format
  spec with a Rust reference implementation for tests.
- Output buffers are read once by the packetizer (the single bitstream write, R4).
- New OYN2 type **16 `Tiles`** (host → viewer, NACK-repaired like video):
  frame id, tile coordinates, palette, runs.
- Tile cache (as in RDP ClearCodec's glyph cache and cache-to-surface):
  tiles are hashed on the GPU; a tile the viewer already holds is sent as a
  reference (cache slot + position), so scrolled text is not resent. Cache
  size negotiated with `textLayer`.
- Variable-length tile output is packed by a GPU prefix-sum compaction pass
  (HLSL and Metal), counted inside the host GPU budget. The packetizer's read
  of the encoded tile buffer (encoded data, not pixels) needs an entry in the
  exception register of the media-path standard.
- Viewer compute shader decodes tiles straight into a GPU overlay texture
  composited over the decoded video in the present pass; the overlay is cleared
  for a tile when video for that region is newer.
- The video encoder gets those tiles as low-priority regions (QP map, plan 11)
  so it spends its bits on motion.

**R3-M0 (2 days, first; runs in stage 1 on real screenshots):** share of changed text tiles with ≤ 16 colours on
Windows ClearType and macOS text at 100% and 200% scale; if low, raise the
palette limit or allow a small residual before writing the format.
**Prototype (3 weeks):** Windows host → WinUI first (HLSL both ends), then Metal on the Mac host.
**Measure:** text crops exact (PSNR = ∞) within the frame of the change;
total bitrate on typing, scrolling and IDE workloads vs video-only, and vs
video with QP map + HEVC 4:4:4 where available (plan 11 D), at equal text
SSIM; host GPU time; viewer GPU time.
**Go:** pixel-exact text on change; total bitrate ≤ 1.3× video-only on
text-heavy workloads; host GPU ≤ 1 ms and viewer ≤ 0.5 ms per 1440p frame.
**Then:** R3-M1 format spec + Rust reference + fuzz, R3-M2 HLSL encoder/decoder,
R3-M3 Metal encoder (Mac host), R3-M4 integration with QP maps and refinement
(07): refinement keeps handling photos, tiles handle text. Behind `--text-layer`.

## R4 — Motion-only super-resolution on weak links

**Idea.** When the link is weak, send motion video at a lower resolution and
upscale it on the viewer GPU with a super-resolution filter, while text stays
native through R3's lossless tiles. Two layers: crisp text, smooth motion.

**Design sketch.**
- Host ABR already drops resolution under pressure (`reconfigureResolution`);
  with R3 on, text regions are exempt because they travel as tiles.
- Viewer upscaling: NVIDIA RTX Video Super Resolution through the D3D11 video
  processor's driver extension (`VideoProcessorSetStreamExtension`); Intel's
  equivalent where the driver exposes it; otherwise a GPU shader upscaler
  (AMD FidelityFX FSR 1, EASU + RCAS, MIT licence; Lanczos as the reference
  baseline). AMD: AMF HQ scaler as a candidate before the shader. MetalFX
  spatial upscaling is recorded for the Phase 3 Mac viewer.
- The NVIDIA and Intel extension GUIDs are not publicly documented by the
  vendors (VLC and mpv take them from Chromium). RTX VSR is switched on and
  its quality level chosen by the user in the NVIDIA Control Panel, needs
  driver 530+, is off on battery and can draw much more power; the viewer
  probes it (`VideoProcessorGetStreamExtension`), shows when it is off, and
  treats Intel support as unknown until measured. The NVIDIA RTX Video SDK is
  the app-controlled alternative.
- Driver super-resolution runs inside the video-processor blit, so while SR
  is on the presenter cannot use the zero-pass present of plan 11 B.

**Prototype (1 week):** WinUI on the RTX 5070, throttled 2.4 GHz profile.
**Measure:** VMAF NEG (enhancement gain capped, since SR sharpening inflates
plain VMAF) of the upscaled stream vs native at the same bitrate, on motion
regions only; text SSIM with R3 on; GPU time; power at VSR quality 1 and 4.
**Go:** at the throttled profile's bitrate, upscaled VMAF NEG ≥ native-resolution
VMAF NEG + 5 points, with text unchanged (R3 tiles), and viewer GPU time ≤ 1.5 ms.
**Then:** R4-M1 SR selection by capability, R4-M2 ABR policy that prefers
"lower resolution + SR" over "lower quality" on supporting viewers. Behind `--super-res`.

## Shared

- Each prototype writes `docs/verification/phase-1-research-r<N>.md` with the
  numbers and the go/no-go call.
- All new OYN2 types (15, 16) are negotiated by capability (`motionHints`,
  `textLayer`) like plan 10's; nothing changes for older peers.
- Order: R3 first (largest expected gain for the "sharp text" goal, and R4
  depends on it), then R1, R2, R4.
- Desk research with prior art, APIs and a patent scan:
  [../../research/phase-1/README.md](../../research/phase-1/README.md).
  Granted patents look close to R1 (client-side motion prediction) and R2
  (server/client VSYNC offset). A freedom-to-operate review by a patent lawyer
  happens before R1-M2 and R2-M2 leave their flags; prototypes and
  measurements continue meanwhile. The scan is not legal advice.

## File map (prototypes, then production)

New: `crates/host/src/{motion.rs, tiles.rs}`; `crates/host-macos/shaders/{block_match.metal, tiles_encode.metal}`;
`crates/windows-host/shaders/{tiles_encode.hlsl}`; `crates/win-presenter/shaders/{tiles_decode.hlsl, reproject.hlsl}`;
`crates/win-presenter/src/{reproject.rs, beam_race.rs, super_res.rs}`;
`crates/protocol/src/{motion.rs, tiles.rs}`; `crates/tilecodec/` (Rust reference format + tests);
`fuzz/fuzz_targets/tiles.rs`; `docs/verification/phase-1-research-r{1,2,3,4}.md`.

## Compatibility and rollback

Every idea is capability-gated and flag-gated; video alone remains a complete
stream, so turning any of them off falls back to today's behaviour.

## Risks

- Prediction artefacts (R1) and tear lines (R2) make things feel worse → strict gates, automatic disable on mismatch.
- GPU format drift between HLSL, Metal and the Rust reference (R3) → one spec, bit-exact tests against the reference.
- Vendor-specific SR (R4) → shader fallback; capability detection.
- Schedule: these are open-ended; the owner chose to include them in Phase 1, so
  Phase 1's end date moves with them.
