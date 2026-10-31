# Phase 1 frontier research — desk research

Desk research (public sources only, no production code) for the four ideas in
[plan 12](../../plans/phase-1/12-frontier-research.md). Done 2026-10-31.

| File | Idea |
|---|---|
| [r1-scroll-reprojection.md](r1-scroll-reprojection.md) | R1 Scroll/drag reprojection |
| [r2-beam-racing.md](r2-beam-racing.md) | R2 Beam racing + phase lock |
| [r3-gpu-text-layer.md](r3-gpu-text-layer.md) | R3 GPU-only lossless text layer |
| [r4-motion-super-resolution.md](r4-motion-super-resolution.md) | R4 Motion-only super-resolution |

## Summary

| Idea | Closest prior art | What may be new (cautious) | Patent concern | Main recommended change |
|---|---|---|---|---|
| R1 | VR timewarp/spacewarp; Mosh predictive echo; speculative VNC (Lange et al. 2008); local window drags (Parallels, VMware); ZeniMax "anticipated motion vectors" for game streaming | Learned per-region scroll gain from host motion hints tagged by input `seq`, applied to a 2D desktop frame on the viewer GPU | **High** (ZeniMax, Parallels, VMware, Citrix granted families) | Spike R1-S0: measure how often Desktop Duplication actually reports move rects for modern apps; block-matcher as default on both hosts; Mosh-style trust rule |
| R2 | Blur Busters / WinUAE beam racing; Sony VSYNC sync/offset family; AMD server frame-start delay; GeForce NOW Cloud G-SYNC | Phase lock + dirty-region-aware tearing for desktop streaming together | **High** for host phase lock (Sony, AMD granted); lower for tearing present | Tearing present only where PresentMon shows independent flip (likely full screen only); raster from vblank timestamps; split the gate |
| R3 | RDP ClearCodec (glyph cache, RLEX palette), RDP cache-to-surface, PCoIP build-to-lossless, HEVC SCC / AV1 palette+IntraBC; GNOME Remote Desktop GPU damage detection | Whole text-tile path (classify, encode, decode, composite) on the GPU at both ends | **Medium** (Microsoft tile classification, Teradici text patents; long public prior art) | Add a tile cache; add HEVC 4:4:4 + QP map as a second baseline; measure tile acceptance on real AA text; register the tile-buffer read |
| R4 | NAS (OSDI 2018) and SR-aware ABR research; RTX VSR / Intel VSR via D3D11 extension in VLC, mpv, Chromium | Upscaled motion layer + native lossless text layer, ABR preferring "lower res + SR" for motion only | **Medium** (SR-aware ABR applications) | Gate on VMAF NEG + text SSIM; FSR 1 as shader fallback; detect user toggle; measure power |

## Proposed edits to plan 12

Made in a separate commit to
[12-frontier-research.md](../../plans/phase-1/12-frontier-research.md):

1. **R1:** move rects described as "where Windows reports them", not "exact, free"; new spike R1-S0 (move-rect coverage); block-matcher may run on both hosts; Mosh-style trust rule (predict only with a recent, recently correct hint).
2. **R2:** tearing present limited to sessions where the swap chain is in independent flip (checked with PresentMon, spike R2-S0), expected to mean full screen; raster line estimated from frame-statistics timestamps, `D3DKMTGetScanLine` only for calibration; off under VRR; Mac phase control noted as private API, reportedly ≤ 60 Hz; gate split into phase-lock (≥ 3 ms) and tearing (≥ 1 ms) parts.
3. **R3:** tile cache in the R3-M1 format; R3-M0 tile-acceptance measurement; second gate baseline (video + QP map + HEVC 4:4:4); compaction pass inside the GPU budget; note that the tile-buffer read needs an exception-register entry.
4. **R4:** gate uses VMAF NEG on motion regions; FSR 1 as default shader fallback, AMF HQ scaler as an AMD candidate; capability probing and power measurement; SR forces a video-processor pass.
5. **Shared:** freedom-to-operate review by a patent lawyer before R1-M2 and R2-M2 leave their flags; prototypes and measurements continue.

Not changed here (outside plan 12): [gpu-media-path.md](../../design/gpu-media-path.md)
should get an exception-register entry for reading the encoded tile buffer (R3)
and a note that super-resolution needs a video-processor pass (R4). Left for
the owner to decide.

## Method and limits

- Searches ran through a web search tool. From the research sandbox only
  GitHub and Apple developer pages could be opened directly; Microsoft Learn,
  patent sites, vendor blogs and forums could not. Claims from those sources
  are cited from search-result summaries of the linked page and should be
  re-read before decisions rest on them.
- Open-source code was cloned and read at the commits linked in each file
  (FreeRDP `dae0390`, xrdp `5e7decc`, RustDesk `94c321d`, Sunshine `68f637a`,
  moonlight-qt `1ced9dd`, Guacamole `0ad7dc5`, Xpra `63b0708`, GNOME Remote
  Desktop `265339d`, VLC `c783406`, mpv `9e2ed65`).
- **Patents:** this is a scan, not a search report. Owners and status come from
  search summaries and were not checked on the patent office record; expiry
  dates were not computed. **None of this is legal advice. Whether any patent
  affects the project is a question for a patent lawyer.**
- Novelty cannot be proven by a search; "may be new" means "we did not find it".
