# R2 — Beam racing and phase lock: desk research

Plan: [../../plans/phase-1/12-frontier-research.md](../../plans/phase-1/12-frontier-research.md) (R2).
Researched 2026-10-31. How sources were checked: see [README](README.md#method-and-limits).

## Summary

1. Beam racing is well documented in emulators (WinUAE, Blur Busters "lagless VSYNC"); phase-locking server frames to client VSYNC is well documented in cloud gaming patents (Sony, AMD).
2. The viewer half (tearing present while the raster is outside the changed region) likely **does not work in a WinUI window**: windowed tearing needs independent flip, and a composed `SwapChainPanel` usually stays in composed flip, where DWM never tears.
3. The host half on the Mac depends on `CGVirtualDisplay`, a private API reportedly capped at 60 Hz; ScreenCaptureKit gives no documented control of capture phase.
4. Patent risk is **high**: Sony holds a granted family on synchronising and offsetting server/client VSYNC for cloud gaming; AMD holds a granted patent on delaying server frame start from client feedback so frames land just before client VSYNC.
5. Recommended: limit tearing present to full screen and verify the present mode with PresentMon; estimate the raster from vblank timestamps instead of polling; split the gate into phase-lock and tearing parts; legal review before R2-M2 ships.

## Prior art

| Work | What it does | Relevance |
|---|---|---|
| Blur Busters "Lagless VSYNC ON" for emulators ([forum thread](https://forums.blurbusters.com/viewtopic.php?p=33903), [later post](https://forums.blurbusters.com/viewtopic.php?p=34121)) | Present an incomplete frame repeatedly "ahead of the real raster" so the tear line falls in unchanged image; raster from `D3DKMTGetScanLine`, vblank from `D3DKMTWaitForVerticalBlankEvent`; scanline polling is expensive and should be throttled; raster can also be estimated from time since vblank ([post](https://forums.blurbusters.com/viewtopic.php?p=34934)). | Exactly R2(b)'s present technique. |
| WinUAE frameslice beam racing; GroovyMAME patch ([post](https://forums.blurbusters.com/viewtopic.php?p=90393)); RetroArch proposal `retro_set_raster_poll` ([post](https://forums.blurbusters.com/viewtopic.php?p=33903)) | Shipping emulator implementations (WinUAE). | Shows it works in practice in full-screen or independent-flip conditions. |
| Tearline Jedi demo ([blurbusters.com/jedi](https://blurbusters.com/jedi)) | Raster-timed tearlines on GeForce/Radeon. | Proof that tear position can be controlled on PC GPUs. |
| GeForce NOW Cloud G-SYNC + Reflex ([AnandTech](https://www.anandtech.com/show/21292/variable-refresh-rate-support-comes-to-nvidias-geforce-now-cloud-streaming-service), [Engadget](https://www.engadget.com/nvidia-is-bringing-day-passes-and-g-sync-to-geforce-now-182518914.html)) | On VRR displays the client refresh follows the stream; earlier, the service varied the stream rate to the client. | Commercial phase/rate matching; for VRR, plan 11 C already covers it. |
| Moonlight-qt frame pacer, [`dxvsyncsource.cpp` L77](https://github.com/moonlight-stream/moonlight-qt/blob/1ced9dd9b0a2a41ba720b72ae03e356b25fc4243/app/streaming/video/ffmpeg-renderers/pacer/dxvsyncsource.cpp#L77) | Waits on vblank locally (`D3DKMTWaitForVerticalBlankEvent`) to pace presents. | Viewer-only pacing; nothing is sent back to the host. |
| Moonlight-qt tearing present, [`d3d11va.cpp` L592–612, L790](https://github.com/moonlight-stream/moonlight-qt/blob/1ced9dd9b0a2a41ba720b72ae03e356b25fc4243/app/streaming/video/ffmpeg-renderers/d3d11va.cpp#L592-L612) | `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` + sync interval 0 when V-Sync is off. | Tearing anywhere, not raster-aware. |
| Sunshine forks: client sends refresh rate, "capture on present", latency log ([MoreOrLessSoftware release](https://github.com/MoreOrLessSoftware/Sunshine/releases/tag/mlsoft-r6)); Moonlight VRR pacing fork ([Nonary v6.1.0-vrr5](https://github.com/Nonary/moonlight-qt/releases/tag/v6.1.0-vrr5)) | Refresh-rate matching; VRR pacing buffer of 2.5–6 ms. | Community work on rate matching, not phase lock. |

No open-source remote desktop or game streamer we checked feeds the viewer's vblank phase back to the host to shift capture.

## APIs and limits

- **`DXGI_PRESENT_ALLOW_TEARING`** ([DXGI present docs](https://learn.microsoft.com/en-us/windows/desktop/direct3ddxgi/dxgi-present), [VRR docs](https://learn.microsoft.com/en-us/windows/desktop/direct3ddxgi/variable-refresh-rate-displays)): windowed flip-model only, sync interval 0, swap chain created with the allow-tearing flag. **Tearing only actually happens when the swap chain is in independent flip** (direct scan-out, possibly via an MPO plane); in composed flip, DWM presents on vblank ([Microsoft flip-model blog](https://devblogs.microsoft.com/directx/dxgi-flip-model/), [Blur Busters forum](https://forums.blurbusters.com/viewtopic.php?t=13183), [PresentMon issue 212](https://github.com/GameTechDev/PresentMon/issues/212)). We found no authoritative source saying a XAML `SwapChainPanel` can reach independent flip; it is normally composed inside the window.
- **`D3DKMTGetScanLine`** ([function](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/nf-d3dkmthk-d3dkmtgetscanline), [struct](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/d3dkmthk/ns-d3dkmthk-_d3dkmt_getscanline)): returns `InVerticalBlank` and `ScanLine`; Vista+. Cost is not documented; Blur Busters reports it is expensive and should be throttled. Behaviour under VRR is not documented.
- **Frame statistics** ([`DXGI_FRAME_STATISTICS`](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/ns-dxgi-dxgi_frame_statistics), [flip model guide](https://msdn.microsoft.com/en-us/library/hh706346)): `SyncQPCTime` is in `QueryPerformanceCounter` units; swap-chain statistics only for flip model or full screen; first call returns `DXGI_ERROR_FRAME_STATISTICS_DISJOINT`. Good source for vblank timestamps.
- **macOS viewer (Phase 3):** `CAMetalLayer.displaySyncEnabled = false` presents sooner "possibly with ... tearing" ([Apple](https://developer.apple.com/tutorials/data/documentation/quartzcore/cametallayer/displaysyncenabled.md)); no raster position API was found.
- **macOS host:** `CGVirtualDisplay` is private; BetterDisplay's maintainer reports it is capped at 60 Hz and extra rates are ignored ([discussion](https://github.com/waydabber/BetterDisplay/discussions/133)); it may change in any macOS release ([go wrapper notes](https://pkg.go.dev/github.com/go-macos/virtualdisplay)). ScreenCaptureKit's `minimumFrameInterval` is a throttle, not a phase control ([Apple](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/minimumframeinterval)); developers report about one frame of capture delay ([Q&A](https://www.volcengine.com/article/984711), unverified).

## Patents (not legal advice)

Data from search-result summaries; patent pages could not be opened. **Not legal advice; ask a lawyer.**

| Number | Owner (as reported) | Status seen | Why it may be relevant |
|---|---|---|---|
| [US10974142](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/10974142), [US11517817](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11517817) "Synchronization and offset of VSYNC between cloud gaming server and client"; siblings [US11235235](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11235235), [US11801442](https://www.patentarcade.com/video-game-patent/US11801442/synchronization-and-offset-of-vsync-between-peer-to-peer-gaming-devices), [US12121803](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12121803), [US12157054](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12157054), [US12390723](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12390723), [US11395963B2](https://patents.google.com/patent/US11395963B2/en) | Sony Interactive Entertainment (confirmed for US11801442 and US11826643; assumed for the family) | Granted | Tune server or client VSYNC so frames arrive at an ideal offset before client VSYNC, using arrival-time statistics. This is R2(a) phase lock almost word for word. |
| [US12170801B2](https://patents.google.com/patent/US12170801) | Advanced Micro Devices | Granted 2024-12-17 | Adjustable server frame-start delay from client feedback so frames reach the client closer to its VSYNC. Also close to R2(a). |
| [US11826643](https://patents.google.com/patent/US11826643), [US11020661](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11020661), [US11865434](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11865434), [US11420118](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11420118), [US12179096](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/12179096) | Sony Interactive Entertainment | Granted | Overlap encode/transmit/decode/display by slices. Relevant to plan 11 A (slices) as well as R2. |
| Beam racing itself | — | — | No patent by Blur Busters/Rejhon found; the technique is publicly documented since 2018, which is useful prior art. |

Concern level: **high** for host phase lock (R2-M2); **lower** for raster-aware tearing present (R2-M3), which has long public prior art.

## What may be new in our version (stated cautiously)

Combining (a) host capture phase lock driven by viewer vblank reports with (b) dirty-region-aware tearing present on a *desktop* stream. Each half has public prior art or patents; we found no system doing both for remote desktop. Novelty cannot be shown.

## Risks and pitfalls

- **No tearing in a composed window.** If WinUI stays in composed flip, R2-M3 does nothing windowed; and if it does tear, the line can fall across text during typing.
- **Gain is bounded.** On 60 Hz fixed refresh the average wait for the next vblank is about half a refresh (~8.3 ms); phase lock can remove part of it, tearing present a bit more. Network jitter (often several ms on Wi-Fi) eats the margin; Sony's patents use worst-case arrival times for this reason.
- **Host can't move phase freely.** On the Mac only the virtual display's refresh can be nudged, through a private API that may break.
- **Scanline polling cost** and unknown VRR behaviour.

## Recommended changes to plan 12

1. **Spike R2-S0 (1 day):** run PresentMon on the WinUI viewer windowed and full screen on NVIDIA/AMD/Intel; record present mode. If windowed never reaches independent flip, R2-M3 is **full screen only** (plan text change).
2. **Raster estimate from timestamps:** use `GetFrameStatistics` `SyncQPCTime` + refresh period to compute raster line; call `D3DKMTGetScanLine` only to calibrate (e.g. once per second). Disable R2-M3 under VRR.
3. **Split the gate:** (a) phase lock alone: median glass-to-glass at 60 Hz fixed drops ≥ 3 ms; (b) tearing present adds ≥ 1 ms with zero visible tears in typing. Either part can ship alone.
4. **Mac host:** record in the plan that phase control uses a private API reportedly capped at 60 Hz, so R2-M2 is limited to ≤ 60 Hz viewers until proven otherwise.
5. **Freedom-to-operate review** of the Sony VSYNC family and AMD US12170801 before R2-M2 leaves `--beam-race`. R2-M1 (measuring and reporting vblank) and R2-M3 can proceed.
