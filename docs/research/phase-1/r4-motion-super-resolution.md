# R4 — Motion-only super-resolution on weak links: desk research

Plan: [../../plans/phase-1/12-frontier-research.md](../../plans/phase-1/12-frontier-research.md) (R4).
Researched 2026-10-31. How sources were checked: see [README](README.md#method-and-limits).

## Summary

1. The D3D11 route the plan assumes exists and is used by VLC, mpv and Chromium: `VideoProcessorSetStreamExtension` with vendor GUIDs for NVIDIA RTX VSR and Intel VPE super resolution. NVIDIA does not document the GUID publicly; it comes from Chromium. AMD is reached through AMF's HQ scaler instead.
2. RTX VSR is controlled by the user in the NVIDIA Control Panel (the app cannot force it), needs driver 530+, only runs when upscaling, is reported to accept 360p–1440p input, is off on battery, and can draw a lot of power at quality 4. NVIDIA's official app API is the RTX Video SDK (DX11/DX12).
3. Client-side super-resolution to save bandwidth is well studied (NAS, OSDI 2018, and later ABR+SR work); moonlight-qt has an open pull request for VSR but no merged code at the commit we checked.
4. Patent risk is **medium**: published applications cover SR-aware ABR (choosing a lower resolution because the client can upscale).
5. Recommended: use VMAF NEG (and text SSIM) in the gate, FSR 1 (EASU+RCAS, MIT licence) as the shader fallback, check the user toggle and power, and register the extra video-processor pass.

## Prior art

| Work | What it does | Relevance |
|---|---|---|
| NAS, Yeo et al., OSDI 2018 ([paper](https://www.usenix.net/system/files/osdi18-yeo.pdf), [project](https://ina.kaist.ac.kr/projects/nas)) | Sends content-aware SR models with DASH video; client upscales; +43% QoE at equal bandwidth or −17% bandwidth at equal QoE. Follow-ups NEMO, LiveNAS, NeuroScaler ([talk abstract](https://cse.snu.ac.kr/en/community/seminar/806)). | Core idea of "lower resolution + client SR" for streaming. |
| SR-aware ABR: WISH-SR ([arXiv 2201.08197](https://arxiv.org/pdf/2201.08197)), ABUV ([Computer Networks 2024](https://www.sciencedirect.com/science/article/abs/pii/S1389128624008260)), Bitmovin overview ([blog](https://bitmovin.com/blog/ai-video-research/)) | ABR picks bitrate *and* upsampling factor knowing the client can upscale. | Same as R4-M2's policy. |
| Chromium/Edge + RTX VSR ([NVIDIA blog](https://blogs.nvidia.com/blog/rtx-video-super-resolution)), VLC ([news](https://www.club386.com/vlc-media-player-now-enjoys-nvidia-rtx-video-super-resolution-support/)) | Driver SR for web/local video. | Same API path R4 plans; not used for remote desktop. |
| RDP / Citrix / Parsec / GeForce NOW | No public evidence found that their clients apply SR to the stream (GeForce NOW client use of VSR was not confirmed). | — |

The "two layers: lossless text at native resolution + upscaled motion video" combination was not found in public sources.

## Open source

| Project (commit) | What it does | What it does not do |
|---|---|---|
| VLC, [`d3d11_scaler.cpp` L74–116, L463–545](https://github.com/videolan/vlc/blob/c7834066e27cf07a2a15f1e8aab17c12df97e5d4/modules/video_output/win32/d3d11_scaler.cpp#L74-L116) | NVIDIA: checks WDDM build for 530+ driver, probes with `VideoProcessorGetStreamExtension`, then enables with GUID `d43ce1b3-1f4b-48ac-baee-c3c25375e6f7`, `{version 1, method 2, enable}` only when upscaling ([L463–486](https://github.com/videolan/vlc/blob/c7834066e27cf07a2a15f1e8aab17c12df97e5d4/modules/video_output/win32/d3d11_scaler.cpp#L463-L486)). Intel: VPE GUID `edd1d4b9-…`, version 3, mode "preproc", scaling "super resolution"; comment says Intel detection does not work ([L117–120](https://github.com/videolan/vlc/blob/c7834066e27cf07a2a15f1e8aab17c12df97e5d4/modules/video_output/win32/d3d11_scaler.cpp#L117-L120), [L489–550](https://github.com/videolan/vlc/blob/c7834066e27cf07a2a15f1e8aab17c12df97e5d4/modules/video_output/win32/d3d11_scaler.cpp#L489-L550)). AMD: AMF `AMFHQScaler`. Also Moore Threads. Output goes to an intermediate upscaled texture. | No streaming; no per-region SR. |
| mpv, [`vf_d3d11vpp.c` L40–68, L154–175](https://github.com/mpv-player/mpv/blob/9e2ed65eb0c02f99a352dfa1ad3c85ecceefe005/video/filter/vf_d3d11vpp.c#L40-L68) | Same NVIDIA and Intel GUIDs, with a comment pointing to [Chromium `swap_chain_presenter.cc`](https://chromium.googlesource.com/chromium/src/+/5f354f38/ui/gl/swap_chain_presenter.cc) as the source of the identifiers; `scaling-mode` option for Intel VSR / NVIDIA RTX. | — |
| moonlight-qt ([PR #1180](https://github.com/moonlight-stream/moonlight-qt/pulls), "Add Video Super Resolution for Windows (AMD, Intel and NVIDIA) and MacOS") | Proposed VSR for the Moonlight client. | Not in the code at [commit 1ced9dd](https://github.com/moonlight-stream/moonlight-qt/tree/1ced9dd9b0a2a41ba720b72ae03e356b25fc4243) (no super-resolution code found in the renderers). Merge status not verified. |
| AMD FidelityFX FSR 1 ([repo](https://github.com/GPUOpen-Effects/FidelityFX-FSR), [licence](https://github.com/GPUOpen-Effects/FidelityFX-FSR/blob/master/license.txt), [technique](https://gpuopen.com/manuals/fidelityfx_sdk/techniques/super-resolution-spatial/)) | Spatial upscaler: EASU edge-adaptive upsample + RCAS sharpen; single frame, any GPU; MIT-style licence. | Designed for game frames; no video artefact removal. |

## APIs and limits

- **`VideoProcessorSetStreamExtension`** ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11videocontext-videoprocessorsetstreamextension)): GUID meaning is driver-defined; the buffer is passed unchecked to the driver. The NVIDIA and Intel GUIDs are not in vendor public docs we could find; they come from Chromium.
- **RTX VSR behaviour** (mostly third-party reports): user enables it and picks quality 1–4 in NVIDIA Control Panel; all RTX GPUs support all cases at quality 1, xx70+ at quality 4 (NVIDIA FAQ as quoted by [Guru3D](https://forums.guru3d.com/goto/post?id=6107460)); requires R530+ drivers and cannot be forced by the app ([igor'sLAB](https://www.igorslab.de/en/?p=208602), [ghacks](https://www.ghacks.net/?p=184700)); input reported as 360p–1440p ([PCWorld test](https://www.pcworld.com/article/1525299/nvidia-rtx-video-super-resolution-tested.html), [Club386](https://www.club386.com/vlc-media-player-now-enjoys-nvidia-rtx-video-super-resolution-support/); not confirmed by NVIDIA docs we could read); not active at native resolution ([HWCooling](https://www.hwcooling.net/en/?p=142213)); off on battery ([Laptop Mag](https://www.laptopmag.com/news/this-nvidia-tech-can-upscale-video-up-to-4x-instantly-and-you-can-try-it-now)); power reports from +20 W to +300 W depending on quality level and GPU ([Guru3D thread](https://forums.guru3d.com/goto/post?id=6107460), [TechPowerUp forum](https://www.techpowerup.com/forums/posts/4961968)).
- **NVIDIA RTX Video SDK** ([product page](https://developer.nvidia.com/rtx-video-sdk), [getting started](https://developer.nvidia.com/rtx-video-sdk/getting-started), [blog](https://developer.nvidia.com/blog/enhancing-low-resolution-sdr-video-with-the-nvidia-rtx-video-sdk)): official app-controlled SR and artefact reduction; DX11/DX12/Vulkan/CUDA; RTX 20 series or newer. Avoids the user-toggle problem; licence terms not reviewed.
- **MetalFX spatial scaler** ([Apple](https://developer.apple.com/documentation/metalfx/mtlfxspatialscaler)): macOS 13 / iOS 16+, colour texture in, configurable formats; check `supportsDevice:`. Video-specific guidance not found. Fine for the Phase 3 note in the plan.
- **Zero-pass present conflict:** driver SR runs inside the `ID3D11VideoProcessor` blit (VLC writes to an intermediate texture). Plan 11 B aims to present decoder textures with no GPU pass; when SR is on, a video-processor pass is required.

## Patents (not legal advice)

Data from search-result summaries; patent pages could not be opened. **Not legal advice; ask a lawyer.**

| Number | Owner (as reported) | Status seen | Why it may be relevant |
|---|---|---|---|
| [US20240420283](https://patents.justia.com/inventor/christian-timmerer) "Device-adaptive super-resolution based approach to adaptive streaming" | Inventor Christian Timmerer (Bitmovin / University of Klagenfurt area; owner not confirmed) | Published application; grant not verified | Client decides to request a lower-resolution representation and run SR, based on a cost function. Close to R4-M2's ABR policy. |
| [US9467708](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/9467708), [US10798143](https://image-ppubs.uspto.gov/dirsearch-public/print/downloadPdf/10798143) "Selection of resolutions for seamless resolution switching" | not confirmed | Granted | Resolution choice in adaptive streaming; general background. |
| NVIDIA VSR internals | NVIDIA | — | We call a driver feature; we do not implement it. Any licence question is about using the driver/SDK, not about a patent on our side. |

Concern level: **medium** for the ABR policy; **low** for calling a driver scaler or using FSR 1 (open licence).

## What may be new in our version (stated cautiously)

Pairing a reduced-resolution video layer with a native-resolution lossless text layer (R3) in a remote desktop, and letting ABR prefer "lower resolution + SR" only for the motion part. Client SR for streaming and SR-aware ABR are published; the split with native text was not found. Novelty cannot be shown.

## Risks and pitfalls

- **VMAF can be inflated by sharpening**; SR output is sharpened by design. Netflix added VMAF NEG to cap "enhancement gain" ([Netflix VMAF repo](https://github.com/Netflix/vmaf), [Streaming Learning Center](https://streaminglearningcenter.com/blogs/netflix-addresses-vmaf-hackability-with-new-model.html)). A "+5 VMAF" gate on plain VMAF could pass while quality is not better.
- **VMAF is trained on natural video**, not desktop content; text regions should be excluded or measured with text SSIM.
- **User-controlled feature:** RTX VSR may be off or set to quality 1 on the user's machine; Intel detection does not work (VLC). The app must measure, not assume.
- **Power and heat:** high-quality VSR can add tens to hundreds of watts; bad on laptops (and disabled on battery).
- **Resolution switches** in the video layer can cause a visible pop or keyframe; text tiles must stay aligned when the video layer scale changes.

## Recommended changes to plan 12

1. **Gate metric:** use **VMAF NEG** (`vif_enhn_gain_limit=1.0`, `adm_enhn_gain_limit=1.0`) on motion regions only, plus text SSIM; keep "+5 points" but on VMAF NEG.
2. **Shader fallback:** name **FSR 1 (EASU + RCAS)** as the default shader upscaler instead of a generic Lanczos/edge-directed shader; keep Lanczos as the reference baseline.
3. **Capability detection:** probe NVIDIA with `VideoProcessorGetStreamExtension` (as VLC does); treat Intel as "unknown until measured"; consider the RTX Video SDK as the app-controlled NVIDIA path; show in the UI when driver SR is unavailable or off.
4. **Measure power**, not only GPU time, at VSR quality 1 and 4 on the RTX 5070; disable on battery.
5. **Present path:** record that SR needs the video-processor pass (no zero-pass present while SR is active); the presenter switches modes when SR turns on/off.
6. **AMD:** add AMF HQ scaler as a candidate path (used by VLC) before falling back to the shader.
