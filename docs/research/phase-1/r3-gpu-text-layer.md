# R3 — GPU-only lossless text layer: desk research

Plan: [../../plans/phase-1/12-frontier-research.md](../../plans/phase-1/12-frontier-research.md) (R3).
Researched 2026-10-31. How sources were checked: see [README](README.md#method-and-limits).

## Summary

1. Lossless screen-content coding for remote desktop is old and well specified: RDP ClearCodec (glyph cache, residual, bands, palette/RLE subcodec), RDP planar, Teradici "build to lossless", HEVC SCC and AV1 palette + intra block copy.
2. Open-source projects split content into lossless and video regions on the **CPU** (Guacamole, Xpra); GNOME Remote Desktop does **GPU** damage detection (CUDA) and GPU AVC444 view building (Vulkan), but not lossless tile coding. FreeRDP's ClearCodec *encoder* is not implemented.
3. We found no public GPU-only palette+RLE text-tile encoder/decoder for remote desktop, but GPU run-length decoding and GPU lossless decompression (GDeflate) exist.
4. Patent risk is **medium**: Microsoft has a granted patent on classifying RDP tiles (text, text on gradient, simple/dense image) to pick a codec; Teradici has patents on separating and progressively sending text; many SCC palette-coding patents exist.
5. Recommended: add a tile cache (ClearCodec-style) to the format, add HEVC 4:4:4 + QP map as a second baseline in the gate, plan for GPU stream compaction, and add an exception-register entry for reading the encoded tile buffer.

## Prior art

| Work | What it does | Relevance |
|---|---|---|
| RDP ClearCodec ([MS-RDPEGFX 2.2.4.1.1](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/23253264-20f7-4a85-b6b4-023ca955cb3f)) | Three layers: residual (RLE colour runs), bands (vertical bars + V-bar cache), subcodecs (incl. RLEX palette/run-length); glyph cache with `GLYPH_INDEX`/`GLYPH_HIT` flags ([FreeRDP clear.c docs](https://pub.freerdp.com/api/clear_8c.html)). | Closest existing design to R3's format. The glyph cache is the part R3 lacks. |
| RDP `RDPGFX_CACHE_TO_SURFACE_PDU` ([MS-RDPEGFX 2.2.2.7](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/78c00bcd-f5cb-4c33-8d6c-f4cd50facfab)) | Client draws a cached tile instead of receiving it again. | Big win for scrolling text: lines reappear at new positions. |
| RDP AVC444 / AVC420 ([MS-RDPEGFX](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/5f12c20e-2ea1-4ad1-a2a0-019ee3893731), [RDP 10 AVC/H.264 blog](https://cloudblogs.Microsoft.com/enterprisemobility/2016/01/11/remote-desktop-protocol-rdp-10-avch-264-improvements-in-windows-10-and-windows-server-2016-technical-preview/)) and RemoteFX ([MS-RDPRFX](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdprfx/0f20e0d4-1cf6-476b-88a5-a0abd9b02f75)); RemoteFX can be set lossless by policy ([Microsoft Q&A](https://learn.microsoft.com/en-us/answers/questions/520144/remote-desktop-lossless-image-compression)) | Microsoft's answer to sharp text: 4:4:4 video in two 4:2:0 streams, or lossless wavelet. | The "video only" alternative R3 must beat. |
| Teradici / HP Anyware PCoIP "build to lossless" ([Teradici blog](https://connect.teradici.com/blog/the-importance-of-lossless-support), [admin guide](https://anyware.hp.com/web-help/pcoip_agent/graphics_agent/windows/22.01/admin-guide/features/pcoip/ultra/)) | Lossy first, refined in the background to pixel-exact. | Commercial lossless text; CPU/ASIC based. |
| HEVC Screen Content Coding: palette, intra block copy, adaptive colour transform (Xu, Joshi, Cohen, IEEE TCSVT 2016, [MERL TR2015-126](https://merl.com/publications/TR2015-126)); [overview](https://www.cambridge.org/core/services/aop-cambridge-core/content/view/E12DCF69B0A59DD269EFE14CD1AFBFBE/S2048770315000116a.pdf/overview-of-hevc-extensions-on-screen-content-coding.pdf) | Standard codec tools for text and UI. | Same palette idea inside the video codec. Hardware decode of HEVC SCC exists on Intel gen12+ via VA-API ([FFmpeg patch](https://ffmpeg.org/pipermail/ffmpeg-devel/2020-July/266029.html)); hardware *encode* support was not confirmed. |
| AV1 palette (2–8 colours) and IntraBC ([Han, Valin et al., AV1 tools](https://www.jmvalin.ca/papers/AV1_tools.pdf), [AOM tool description](https://aomedia.org/docs/AV1_ToolDescription_v11-clean.pdf), [libaom RT palette](https://aomedia.googlesource.com/aom/+/dc9bddbf559960f2693dd94b5eaa87fec84fe963%5E%21/)) | Screen-content tools in AV1; libaom real-time mode supports palette. | Whether NVENC/AMF/oneVPL AV1 encoders use them was not confirmed. |
| Enhanced colour palette modelling (Och et al., [arXiv 2312.14491](https://arxiv.org/html/2312.14491v3)) | Lossless screen content, beats VVC/HEVC by 0.17–0.44 bpp. | CPU; shows palette coding is strong for screen content. |

## Open source

| Project (commit) | What it does | What it does not do |
|---|---|---|
| FreeRDP, [`clear.c` L1273–1281](https://github.com/FreeRDP/FreeRDP/blob/dae0390a42ab271fa07a35979dfcd5671f83a949/libfreerdp/codec/clear.c#L1273-L1281) | ClearCodec *decoder* on CPU. | `clear_compress` is a "TODO: not implemented" stub; the shadow server sends planar instead ([`shadow_client.c` L1600](https://github.com/FreeRDP/FreeRDP/blob/dae0390a42ab271fa07a35979dfcd5671f83a949/server/shadow/shadow_client.c#L1600)). No GPU path. |
| Apache Guacamole, [`surface.c` L476–562](https://github.com/apache/guacamole-server/blob/0ad7dc5e1b23c84124016a44f0e37144c2858a23/src/common/surface.c#L476-L562) | Per-rect choice of PNG vs JPEG/WebP using a "same pixel as left neighbour" ratio and update rate. | CPU heuristic; no GPU, no tile cache. A cheap reference for "text-like" detection. |
| Xpra, [`video_subregion.py`](https://github.com/Xpra-org/xpra/blob/63b070867dff842ceec50341ae5fcdb6caaba20b/xpra/server/window/video_subregion.py#L60) | Detects a video sub-rectangle from damage statistics; video codec there, lossless/picture codecs elsewhere. | CPU; one rectangle per window. |
| GNOME Remote Desktop, [`grd-cuda-damage-utils.cu`](https://github.com/GNOME/gnome-remote-desktop/blob/265339dc520f7c3978298a2509a22e4cb6c54e99/src/grd-cuda-damage-utils.cu), [`grd-avc-dual-view.comp`](https://github.com/GNOME/gnome-remote-desktop/blob/265339dc520f7c3978298a2509a22e4cb6c54e99/src/shaders/grd-avc-dual-view.comp) | GPU damage detection (CUDA, per-pixel compare) and GPU construction of the two AVC444 views (Vulkan compute). | RemoteFX progressive is encoded on CPU ([`grd-rdp-dvc-graphics-pipeline.c` L1347](https://github.com/GNOME/gnome-remote-desktop/blob/265339dc520f7c3978298a2509a22e4cb6c54e99/src/grd-rdp-dvc-graphics-pipeline.c#L1347)); no GPU lossless tile codec. Closest open-source "screen content on GPU" work. |
| Sunshine, Moonlight, RustDesk | Video only. | No lossless layer. |

## APIs and limits

- **GPU decompression:** DirectStorage GDeflate ships an Apache-2.0 HLSL reference decompressor and CPU codec ([repo README](https://github.com/microsoft/DirectStorage/blob/main/GDeflate/README.md), [DirectStorage 1.1](https://devblogs.microsoft.com/directx/directstorage-1-1-now-available/)). Useful as a reference for GPU-parallel bitstream design; no Metal version found, and DEFLATE-class coding is heavier than plan 12's palette+RLE needs.
- **Metal compute:** threadgroup memory is a per-device limit to be queried ([Apple](https://developer.apple.com/documentation/metal/mtlcomputecommandencoder/setthreadgroupmemorylength(_:index:).md)); 32 KiB measured on M1 ([arXiv 2603.27569](https://arxiv.org/pdf/2603.27569)); SIMD width 32 on Apple silicon ([Apple forum](https://developer.apple.com/forums/thread/709208)); `simd_prefix_exclusive_sum` exists, but cross-threadgroup scans need a multi-pass approach ([forum](https://developer.apple.com/forums/thread/77958)). A 32×32 tile with ≤ 16 colours fits easily; variable-length output across tiles needs a prefix-sum compaction pass on both HLSL and Metal.
- **Readback of encoded tiles:** the packetizer must read the tile bitstream from a GPU buffer. That is encoded data, not pixels (like NVENC output), but [gpu-media-path.md](../../design/gpu-media-path.md) R4/R5 and the exception register do not list it yet.

## Patents (not legal advice)

Data from search-result summaries; patent pages could not be opened. **Not legal advice; ask a lawyer.**

| Number | Owner (as reported) | Status seen | Why it may be relevant |
|---|---|---|---|
| [US8189661B2](https://patents.google.com/patent/US8189661B2/en) (pub. [US20100226548](https://patents.google.com/patent/US20100226548)) | Microsoft | Granted; application 12/400,654 (likely filed 2009, so expiry around 2029–2030 is plausible but **not verified**) | Classifies RDP tiles by colour histogram into text / text on gradient / simple / dense image and picks codec and fidelity. R3's "≤ 16 colours + edge contrast → text tile" is a similar classification. |
| [US8971615](https://patents.google.com/patent/US8971615), [US8760453](https://patents.google.com/patent/US8760453) | not confirmed (returned next to the Microsoft family) | Granted | Image-type classifier and adaptive grid for remote presentation compression. |
| [US8559709B1](https://patents.google.com/patent/US8559709) | Teradici (now HP, as reported) | Granted | Progressive encoding for text: separate text regions, send text mask + refinements. |
| [US8520734B1](https://patents.google.com/patent/US8520734) | Teradici (as reported) | Granted | Lossy layer + refinement layers to lossless. Closer to plan 07 refinement than to R3. |
| [WO2012080713A1](https://patents.google.com/patent/WO2012080713A1/en) | not confirmed | not checked | Tiles classified as text vs image by colour reduction; text lossless, images lossy. |
| [US11036459](https://patents.justia.com/patent/11036459), [US9706212B2](https://patents.google.com/patent/US9706212) and other SCC palette patents | various (not confirmed) | Granted | Palette coding for screen content; mostly tied to HEVC/VVC syntax. |

Concern level: **medium** (classification and lossless-text-region ideas are patented, but the general idea has long public prior art, e.g. RDP ClearCodec, Guacamole, HEVC SCC).

## What may be new in our version (stated cautiously)

Doing the whole text-tile path on the GPU at both ends (classification, palette+RLE encode in HLSL/Metal, decode into an overlay texture composited over hardware-decoded video) with one bit-exact spec. We did not find this published, but GPU damage detection (GNOME Remote Desktop), GPU RLE decoding (patent [US9852522](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/9852522), title only seen) and lossless text layers (RDP, PCoIP) each exist. Novelty cannot be shown.

## Risks and pitfalls

- **Scrolling text costs bits again every frame** unless tiles are cached and re-used at new positions (ClearCodec's glyph cache and RDP cache-to-surface exist for this reason).
- **Anti-aliased and ClearType text has many colours**; the ≤ 16-colour rule may reject much real text (sub-pixel AA on Windows, grayscale AA on macOS). Measure the hit rate early.
- **Seams** where a lossless tile meets lossy video of the next tile; HEVC 4:4:4 at low QP (plan 11) may already be "good enough" for many users.
- **Variable-length GPU output** needs a compaction pass; the 1 ms host budget must include it.
- **Format drift** between HLSL, Metal and Rust (already in plan 12 risks).

## Recommended changes to plan 12

1. **Add a tile cache to the R3-M1 format:** tiles hashed on the GPU; a `TileRef` (cache slot + position) instead of pixels when the viewer has it; cache size negotiated. Pairs well with R1 motion hints.
2. **Second baseline in the gate:** compare total bitrate against both "video only" and "video with QP map + HEVC 4:4:4 where available" (plan 11 D) at equal text SSIM.
3. **Measure tile acceptance rate first (R3-M0, 2 days):** fraction of changed text tiles with ≤ 16 colours on Windows ClearType and macOS rendering at 100% and 200% scale. If low, raise the palette limit or allow a small residual.
4. **Budget the compaction pass** (prefix sum over tile sizes) inside the 1 ms host GPU limit, on both HLSL and Metal.
5. **Exception register:** propose an entry in [gpu-media-path.md](../../design/gpu-media-path.md) for "CPU read of the encoded tile buffer by the packetizer (encoded data, not pixels; ≤ tile bytes per frame)", mirroring the encoder bitstream entry. (Not edited here; plan 12 is the only file this research changes.)
