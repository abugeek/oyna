# 11 — Slice pipelining, zero-copy present, VRR and encoder hints

Owner decision (2026-10-31): add these proven techniques to Phase 1.
Standard: [../../design/gpu-media-path.md](../../design/gpu-media-path.md).
Dependencies: 04-M6 (D3D11VA), 09-M5/M8/M9 (Rust hosts, vendor encoders,
zero-copy Windows host), 05-M2 (viewport), 07-M0 (harness).

## Goal

Shave the remaining milliseconds the frame path still spends waiting: start
sending a frame before it is fully encoded, show decoded pixels without any
extra GPU pass, let a variable-refresh display refresh when the frame arrives,
and tell the encoder where the important pixels are.

**User-visible outcome:** lower glass-to-glass latency, crisper text in moving
content, and no judder from refresh-rate mismatch.

**Non-goals:** HDR; 120 fps game tuning (Phase 3); Metal viewers (Phase 3);
Windows virtual display through IddCx (Phase 2, owner decision).

## Current state (verified)

- OYN2 header (`crates/oyna-transport/src/packet.rs`, 44 bytes) carries
  `frame_size`, `fragment_count` and an FNV-1a `frame_checksum` over the
  **complete** access unit, so the first datagram of a frame cannot leave until
  the whole frame is encoded.
- Encoders return whole frames (NVENC `try_lock` of the full bitstream in
  `capture.rs`; VideoToolbox output callback per frame).
- The Windows presenter blits through `ID3D11VideoProcessor` into a BGRA
  swap chain (`OynaNativeVideoWindows.cpp`); plan 04 keeps that path as the
  baseline.
- Rate control: VideoToolbox `DataRateLimits` over a 1 s window
  (`Encoder.swift` `dataRateLimits`); NVENC preset defaults in `capture.rs`.
- No use of dirty rects, QP/emphasis maps, 4:4:4, or refresh-rate matching.

## Design

### A. Slice pipelining (Windows NVENC host first)

- **Protocol:** new OYN2 packet type **11 `VideoSlice`**, negotiated by the
  capability `"slices": {"version": 1}` and a viewer hello flag. Same 44-byte
  header, but `frame_size`, `fragment_*`, FEC fields and `frame_checksum`
  describe **one slice**; a 4-byte payload prefix carries `slice_index u16` and
  `slice_count u16` (0 = not known yet); flag `0x10 LAST_SLICE` marks the end
  of the frame. FEC groups never span slices. `Video` (type 1) is unchanged for
  peers without the capability.
- **NVENC:** `sliceMode = 3` (slices per frame), 4–8 slices,
  `enableSubFrameWrite = 1`; the encode thread polls
  `nvEncLockBitstream(doNotWait)` and hands each completed slice
  (`sliceOffsets`) to the packetizer immediately.
- **AMF / oneVPL:** slices supported; whether partial output can be read
  before the frame completes is checked in spike P3; if not, slices still help
  loss resilience but not latency on those GPUs.
- **VideoToolbox:** no public per-slice output (only
  `kVTCompressionPropertyKey_MaxH264SliceBytes`), so the Mac host keeps whole
  frames. Honest limit, recorded in the standard.
- **Viewer:** reassembles per slice; decode still starts when the frame's last
  slice arrives (D3D11VA decodes whole pictures), so the gain is the overlap of
  encode with network transfer: roughly `min(encode time, send time)` per
  frame, measured in P3.

### B. Zero-copy present on Windows

- **Spike P1:** the Windows Composition Swapchain API (`IPresentationFactory`,
  `IPresentationManager`, `IPresentationSurface`,
  `AddBufferFromResource`) presenting the D3D11VA output textures **directly**
  (NV12, no video-processor pass), attached to the WinUI visual tree through
  DirectComposition. Checks: decoder output as individual textures usable as
  presentation buffers on NVIDIA/AMD/Intel, NV12 accepted, immediate present
  (no target time), present statistics give the real display time, MPO overlay used.
- If P1 passes, plan 04's presenter gets a third surface mode
  (`SurfaceTarget::PresentationManager`) and it becomes the default in WinUI;
  the composition swap chain + video processor stays as the fallback.
- The Mac and iOS equivalent (decoder IOSurface set as `CALayer.contents`,
  committed immediately) is recorded for the Phase 3 Metal viewers.

### C. Variable refresh (VRR) present

- Windows: flip-model presentation with `DXGI_PRESENT_ALLOW_TEARING` and sync
  interval 0 when the display supports VRR (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`)
  and Windows' "variable refresh rate for windowed games" is on (or the window is
  full screen); the panel then refreshes when our frame arrives. Detection and
  a setting "Lowest latency (VRR)"; default on when supported and the session
  is full screen.
- With fixed-refresh displays, present stays on the waitable object (plan 04).

### D. Encoder hints

- **Dirty and move rects:** Windows Desktop Duplication
  (`GetFrameDirtyRects`, `GetFrameMoveRects`) and ScreenCaptureKit
  (`SCStreamFrameInfo.dirtyRects`) feed `crates/host`:
  - no dirty rects → no encode (complements 07 still detection);
  - move rects → scroll hints for plan 12 R1.
- **Text-aware quality map (NVENC, AMF, oneVPL):** a D3D11 compute shader on
  the captured texture computes per-16×16-block edge density inside dirty
  regions (< 0.2 ms at 1440p) and produces an emphasis/QP-delta map: lower QP
  on text-like blocks, higher on flat or photographic ones. NVENC
  `qpDeltaMap`/emphasis level map, AMF ROI map, oneVPL `mfxExtEncoderROI`.
  VideoToolbox has no public per-region QP; the Mac relies on constant quality
  and refinement (07).
- **One-frame size cap:** NVENC `vbvBufferSize = vbvInitialDelay =
  bitrate / fps` (single-frame VBV); VideoToolbox `DataRateLimits` gains a
  second pair `[bytes per frame interval, 1/fps]`. A frame can never be larger
  than the link can deliver in one frame interval, so no queue builds.
- **4:4:4 chroma for text:** when the host encoder supports HEVC 4:4:4
  (NVENC `chromaFormatIDC = 3`) and the viewer's D3D11VA reports a 4:4:4 HEVC
  decode profile, negotiate it via the capabilities `codecs` list
  (`"hevc444"`) and a viewer opt-in control; otherwise 4:2:0. Spike P2
  confirms decoder profile availability on the rig GPUs. Not on the Mac host
  (no 4:4:4 hardware HEVC encode exposed).
- **Refresh matching:** plan 05's `VIEWPORT` packet gains `refresh_mhz u32`
  (millihertz; the packet is not built yet, so this is part of version 1); the
  Mac virtual display is created at the viewer's measured refresh so 59.94 vs
  60 Hz pulldown judder disappears. Windows hosts get the same with IddCx in Phase 2.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| P1 | Spike: Composition Swapchain API with D3D11VA textures, NV12, immediate present, MPO | n/a | Record per GPU vendor |
| P2 | Spike: HEVC 4:4:4 decode profiles via D3D11VA on rig GPUs; NVENC 4:4:4 encode | n/a | Record |
| P3 | Spike: NVENC sub-frame slice output timing; AMF/oneVPL partial output | n/a | Encode-start-to-first-slice and per-slice timings |
| M1 | OYN2 `VideoSlice` (11) + `slices` capability in `crates/oyna-transport` and `crates/protocol`; per-slice FEC and reassembly | Unit: reassembly with loss/reorder per slice, FEC per slice, mixed old/new peers | n/a |
| M2 | NVENC slice output → packetizer (Windows host) | Hardware `#[ignore]` test: slices arrive before frame end | Glass-to-glass p50/p95 before/after on Windows host → WinUI |
| M3 | `SurfaceTarget::PresentationManager` (if P1 passed) | Presenter tests on WARP where possible | `MediaPathStats`: 0 GPU passes between decode and display; latency before/after |
| M4 | VRR present + setting | Unit: capability detection | VRR monitor: present-to-photon before/after |
| M5 | Dirty/move rects in `crates/host` (both hosts); text-aware QP map (Windows vendors) | Unit: map generation on fixtures; shader output vs CPU reference in tests | Text SSIM during scrolling at equal bitrate before/after |
| M6 | One-frame size cap on all encoders | Unit: config builders | Freezes at 3% loss and latency p95 before/after |
| M7 | HEVC 4:4:4 negotiation (if P2 passed) | Protocol tests; negotiation fallback | Coloured text crop vs 4:2:0 |
| M8 | Refresh matching through `VIEWPORT.refresh_mhz` | Unit: virtual display mode selection | Judder test (moving ticker) at 59.94/60/120 Hz viewers |

## File map

New: `crates/oyna-transport/src/slice.rs`; `crates/host/src/{dirty.rs, qp_map.rs}`;
`crates/windows-host/src/{slices.rs, qp_map.hlsl, qp_map.rs}`;
`crates/win-presenter/src/presentation_manager.rs`;
`docs/verification/phase-1-spike-{presentation-manager, hevc444, slices}.md`.

Modified: `crates/oyna-transport/src/{packet.rs, sender.rs, reassembler.rs, fec.rs}`;
`crates/protocol/src/viewport.rs` (refresh field); `crates/host-macos/src/{encoder.rs, capture.rs, virtual_display.rs}`;
`crates/windows-host/src/encoder/*`; `crates/win-presenter/src/*`; `crates/viewer/src/*`;
`windows-app/.../SessionWindow.xaml.cs` (VRR setting).

## Test plan

- Unit/fuzz: slice reassembly and FEC (`fuzz/fuzz_targets/opv2_slices.rs`).
- Hardware: NVIDIA (RTX 5070) for slices, QP maps and 4:4:4; AMD and Intel
  machines for P1/P2/P3 vendor coverage (borrowed if needed); a VRR monitor.
- Measure: glass-to-glass p50/p95, encode-to-first-datagram, decode-to-photon,
  text SSIM under motion, `MediaPathStats`.

## Compatibility and rollback

`VideoSlice` is a new OYN2 type sent only after negotiation; type 1 framing is
untouched. `hevc444` appears only in capabilities and is opt-in. The
`VIEWPORT` refresh field is defined before the packet ships. Every item has a
flag; rollback = flag off.

## Risks

- Composition Swapchain API constraints differ by driver → P1 per vendor,
  fallback path stays.
- QP maps can starve motion regions → cap the QP delta range; A/B by measurement.
- Slices cost a little compression efficiency → slice count tuned in M2.

## Open questions / decisions for the user

None beyond the owner's decision to include this work.
