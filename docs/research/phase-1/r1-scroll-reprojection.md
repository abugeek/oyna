# R1 — Scroll and drag reprojection: desk research

Plan: [../../plans/phase-1/12-frontier-research.md](../../plans/phase-1/12-frontier-research.md) (R1).
Researched 2026-10-31. How sources were checked: see [README](README.md#method-and-limits).

## Summary

1. The idea has close relatives: VR timewarp, Mosh's predictive echo, speculative remote display (VNC), and client-side window moves in Parallels and VMware products.
2. No open-source remote desktop we checked predicts scrolling on the viewer. They only copy pixels when the *server* says a region moved (RDP surface-to-surface, Xpra "scroll").
3. Desktop Duplication move rects exist, but no source confirms they are reported for modern composited scrolling (browsers, Electron, UWP). This must be measured before relying on them.
4. Patent risk is **high**: ZeniMax has a granted family on client-side "anticipated motion vectors" applied before the server frame arrives; Parallels and VMware have families on local window moves; Citrix has local scrolling of hosted apps.
5. Recommended: add a move-rect coverage spike, keep the block-matcher as the default on both hosts, and get a freedom-to-operate review before R1 ships (prototyping is not shipping).

## Prior art

| Work | What it does | Relevance |
|---|---|---|
| Oculus Asynchronous Timewarp ([ATW examined](https://developer.oculus.com/blog/asynchronous-timewarp-examined)) and Asynchronous Spacewarp ([ASW](https://developers.meta.com/horizon/blog/asynchronous-spacewarp/), [ASW 2.0](https://developer.oculus.com/blog/developer-guide-to-asw-20)) | Warps the last rendered frame to the newest head pose just before scan-out; ASW extrapolates motion from previous frames. Oculus notes ATW judder can look nearly as bad as skipped frames in some conditions. | The model for R1. VR knows the head pose exactly; R1 has to *guess* the app's scroll response, which is the hard part. |
| Mosh predictive local echo ([USENIX ATC 2012 paper page](https://www.usenix.org/conference/atc12/technical-sessions/presentation/winstein), [slides](https://usenix.org/sites/default/files/conference/protected-files/winstein_atc12_slides.pdf)) | Client guesses the server's echo in "epochs"; shows a prediction only once an earlier one in the epoch is confirmed; becomes tentative when unsure. About 70% of keystrokes shown instantly in their trace. | Best published design for *when* to trust predictions. R1's "disable for 2 s on mismatch" is the same idea; Mosh's "confirm first, then predict" is stricter. |
| Speculative remote display, Lange, Dinda, Rossoff, USENIX ATC 2008 ([paper](https://www.usenix.org/conference/2008-usenix-annual-technical-conference/experiences-client-based-speculative-remote), [HTML](https://static.usenix.org/events/usenix08/tech/full_papers/lange/lange_html/index.html)) | VNC client predicts the next screen update from input with simple Markov models and applies it immediately; undoes wrong ones. | Closest academic prior art for "predict desktop updates on the viewer". |
| Microsoft Research Outatime ([tech report](https://www.microsoft.com/en-us/research/wp-content/uploads/2016/02/outatime_techreport2014.pdf)) | Cloud gaming: server renders speculative future frames; client picks/reprojects. | Shows the server-side alternative (render ahead) and its cost. |
| Stadia "negative latency" ([Engadget](https://www.engadget.com/2019-10-10-google-stadia-negative-latency.html)) | Announced input prediction; never documented in detail. | Marketing only; no technical design to learn from. |
| RDP graphics pipeline `RDPGFX_SURFACE_TO_SURFACE_PDU` ([MS-RDPEGFX 2.2.2.6](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpegfx/0b19d058-fff0-43e5-8671-8c4186d60529)) | Server tells the client to copy a rectangle within or between surfaces (used for scroll/move). | Server-driven copy: saves bandwidth, not latency. Same as our `MotionHint` *after* the real motion. |

## Open source

| Project (commit) | What it does for this idea | What it does not do |
|---|---|---|
| FreeRDP shadow server, [`win_dxgi.c` L743–799](https://github.com/FreeRDP/FreeRDP/blob/dae0390a42ab271fa07a35979dfcd5671f83a949/server/shadow/Win/win_dxgi.c#L743-L799) | Calls `GetFrameMoveRects`. | Only adds each move's *destination* to the invalid region and re-encodes it; does not send surface-to-surface copies. |
| FreeRDP client, [`gfx.c` L1516](https://github.com/FreeRDP/FreeRDP/blob/dae0390a42ab271fa07a35979dfcd5671f83a949/libfreerdp/gdi/gfx.c#L1516) | Executes server-sent `SurfaceToSurface` copies. | No prediction. |
| xrdp, [`xrdp_egfx.c` L297](https://github.com/neutrinolabs/xrdp/blob/5e7deccfe10770d3bef867f819d7a66434faf074/xrdp/xrdp_egfx.c#L297), [`xrdp_encoder.c` L1224–1252](https://github.com/neutrinolabs/xrdp/blob/5e7deccfe10770d3bef867f819d7a66434faf074/xrdp/xrdp_encoder.c#L1224-L1252) | Forwards surface-to-surface copies from its X backend to the RDP client. | No prediction. |
| Xpra, [`motion.pyx`](https://github.com/Xpra-org/xpra/blob/63b070867dff842ceec50341ae5fcdb6caaba20b/xpra/server/window/motion.pyx#L44-L183), [`video_compress.py` L1865](https://github.com/Xpra-org/xpra/blob/63b070867dff842ceec50341ae5fcdb6caaba20b/xpra/server/window/video_compress.py#L1865) | Server detects vertical scrolling by hashing each pixel row (xxh3) and matching rows between frames, then sends a "scroll" encoding (copy commands + new strip). | CPU-only; server-driven; no viewer prediction. A working reference for host-side scroll detection without OS move rects. |
| RustDesk, [`dxgi/mod.rs` L139](https://github.com/rustdesk/rustdesk/blob/94c321d05ce02ee73304e6cf99187e2d4d96e409/libs/scrap/src/dxgi/mod.rs#L139-L140) | Only a comment noting move/dirty rects "can help". | Does not use them. |
| Sunshine ([Windows display code](https://github.com/LizardByte/Sunshine/tree/68f637a261abb2dd2f215e732d29a7de16de732a/src/platform/windows)) / Moonlight | Nothing found (grep for move/dirty rects returned no hits). | Game streaming; no desktop motion hints. |

## APIs and limits

- **Desktop Duplication move rects** ([`GetFrameMoveRects`](https://learn.microsoft.com/en-us/windows/desktop/api/dxgi1_2/nf-dxgi1_2-idxgioutputduplication-getframemoverects), [Desktop Duplication overview](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)): exist since Windows 8; each entry is a source point plus destination rect; must be applied before dirty rects. **Not found in any source:** which apps actually produce them. Composited scrolling (Chromium, Edge, VS Code, WinUI) may show up only as dirty rects. Treat "exact, free" as unproven.
- **ScreenCaptureKit** [`SCStreamFrameInfo.dirtyRects`](https://developer.apple.com/documentation/screencapturekit/scstreamframeinfo/dirtyrects): per Apple's description (as quoted in search results), covers redrawn *and moved* regions, but gives no motion vector. A block-matcher on the Mac is therefore required, as plan 12 assumes.
- **Viewer input:** Windows precision touchpads deliver smooth `WM_MOUSEWHEEL` deltas (small, non-120 multiples) via Direct Manipulation, and inertia is generated on the viewer side ([Precision Touchpad guide](https://learn.microsoft.com/en-gb/windows/win32/input-precisiontouchpad/precision-touchpad-guide), [Chromium note](https://chromium.googlesource.com/chromium/src/+/e8a107c96/ui/gfx/win/direct_manipulation.h), [Mozilla bug 1193202](https://bugzilla.mozilla.org/show_bug.cgi?id=1193202)). On a Mac host, apps apply their own momentum based on `NSEvent` `phase`/`momentumPhase` ([Apple docs](https://developer.apple.com/tutorials/data/documentation/appkit/nsevent/momentumphase.md), [OpenJDK thread](https://mail.openjdk.org/pipermail/awt-dev/2016-September/012050.html)). So the viewer's predicted motion and the host app's real motion come from two different momentum models.

## Patents (not legal advice)

Patent pages could not be opened from the research sandbox; data below is from search-result summaries and must be checked on the patent office record. **This is not legal advice. Whether any of these affects the project is a question for a patent lawyer.**

| Number | Owner (as reported) | Status seen | Why it may be relevant |
|---|---|---|---|
| [US10341678](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/10341678) and continuations ([US11323740](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11323740), [US11503332](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11503332), [US11533504](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11533504), [US11601670](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11601670), [US11695951](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/11695951), [US12219171](https://patentsgazette.uspto.gov/week05/OG/html/1531-1/US12219171-20250204.html)); related [US10148978](https://patents.google.com/patent/US10148978) | ZeniMax Media | Granted (US10341678 issued 2019-07-02; US12219171 published 2025-02) | "Player input motion compensation by anticipating motion vectors": client caches motion vectors, tags inputs, applies estimated motion to the video *before* the server frame arrives. Conceptually very close to R1's gain model + hint tagging by input `seq`. |
| [US11507398B1](https://patents.google.com/patent/US11507398), [US11941418](https://patents.justia.com/patent/11941418), [US12242869](https://patentsgazette.uspto.gov/week09/OG/html/1532-1/US12242869-20250304.html) | Parallels International | Granted (2022, continuations to 2025) | Client moves/resizes a cached window image locally during drag, replaced by the server image later. Close to R1's "drag" half. |
| [US10579241B2](https://patents.google.com/patent/US10579241), [US10564829B2](https://patents.google.com/patent/US10564829) | VMware (now Omnissa, as reported) | Granted | Optimizing window move/resize for remoted applications on the client. |
| [US9558013B2](https://patents.google.com/patent/US9558013) | Citrix Systems (reported prior assignee TIBCO) | Granted; expiry not checked | Local scroller on the client for server-hosted apps; server viewport synced after the gesture ends. |
| [US9686520](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/9686520), [US10750139](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/10750139) | Microsoft (as reported) | Granted | Client reconstructs the viewport from a server frame rendered for a predicted viewpoint, filling holes. |
| [US8253732B2](https://patents.google.com/patent/US8253732B2/en), [US20090080523A1](https://patents.google.com/patent/US20090080523A1/en) family | not confirmed | not checked | Client applies server-sent motion commands to cached frames. Closer to server-driven copy than prediction. |
| [US7991831B2](https://patents.google.com/patent/US7991831) | Northwestern University | Google Patents lists "Expired – Fee Related" | Speculative remote display (the 2008 paper). Useful as prior art. |
| [US11016560B1](https://patents.google.com/patent/US11016560B1/en) | not confirmed | not checked | "Video timewarp" for cloud rendering. |

Concern level: **high** (several granted families on client-side motion prediction for remote video, one of them very close).

## What may be new in our version (stated cautiously)

We found no public system that (a) learns a per-region "pixels per input delta" gain from host-reported motion tagged with the causing input sequence number, and (b) shifts the affected region of a *2D remote desktop* frame on the viewer GPU on scroll input. Pieces of this exist separately (VR warps, Mosh epochs, Xpra scroll detection, local window drags, ZeniMax motion-vector anticipation for games). We cannot show novelty; the ZeniMax family in particular describes a similar mechanism for games.

## Risks and pitfalls others hit

- **Wrong predictions feel worse than lag.** Oculus reports ATW judder can look nearly as bad as skipped frames ([ATW examined](https://developer.oculus.com/blog/asynchronous-timewarp-examined)); Mosh only shows predictions it has evidence for ([paper page](https://www.usenix.org/conference/atc12/technical-sessions/presentation/winstein)).
- **Move rects may be rare.** If composited apps report only dirty rects, the Windows host gets no hints for exactly the apps people scroll most.
- **Two momentum models.** Windows touchpad inertia (viewer) vs macOS app momentum (host) will disagree at the end of a fling; the end-of-scroll correction is where rubber-banding shows.
- **Sticky headers, parallax, lazy-loaded content** move differently from the scrolled body; a single region shift is wrong at their edges.
- **Hint latency.** The first hint arrives one RTT after the first input, so the very first scroll tick cannot be predicted from fresh data; only from the remembered gain.

## Recommended changes to plan 12

1. **Add spike R1-S0 (2 days, before R1-M1):** log `GetFrameMoveRects` vs dirty rects while scrolling in Edge/Chrome, VS Code, Word, File Explorer, Settings, Notepad. Record the share of scroll frames that carry a move rect. Wording change: "move rects (exact, free)" → "move rects where Windows reports them (coverage measured in R1-S0); otherwise the same GPU block-matcher as the Mac".
2. **Make the block-matcher shared (HLSL + Metal)** if R1-S0 shows low coverage; the Xpra row-hash approach is a simple CPU reference for tests.
3. **Mosh-style trust rule:** predict for a region only if its last hint is < 500 ms old and the last N predictions in that region matched; otherwise wait for the real frame.
4. **Measure end-of-fling error separately** (last 300 ms of a momentum scroll), since that is where the two momentum models diverge.
5. **Freedom-to-operate review** of the ZeniMax, Parallels, VMware and Citrix families before R1-M2 leaves the `--reproject` flag. Prototyping and measuring can proceed.
