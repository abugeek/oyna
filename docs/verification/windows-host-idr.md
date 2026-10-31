# Windows host: forced keyframes were not IDR frames (2026-10-26)

## Symptom

While testing HEVC tiles (see tile-hevc-webcodecs-2026-10-26.md) nearly every frame
the host flagged as a keyframe contained a P/CRA slice, and a WebCodecs decoder
rejected it.

## Cause

The host runs NVENC with picture type decision enabled (`enable_ptd: true`). The
`nvenc` 0.1.0 wrapper only set `picture_type` in `NV_ENC_PIC_PARAMS`; NVENC ignores
that under PTD unless `NV_ENC_PIC_FLAG_FORCEIDR` is also set. So `force_keyframe`
(keyframe requests from viewers, loss recovery, ABR restarts, late joins) marked the
packet as a keyframe while the encoder produced an ordinary frame. Only the very
first frame of an encoder session, and the encoder's own GOP, were real IDRs.

## Fix

`third_party/nvenc` is a vendored copy of the crate (MIT) with one patch: an IDR
request also sets `ForceIDR | OutputSpspps` (`third_party/nvenc/PATCHES.md`). The
workspace uses it through `[patch.crates-io]`.

## Measurement

Method: view-only Windows host on this PC (`--port 5951 --view-only`), a tile in the
Tauri app on H.264, a hook on `EncodedVideoChunk` that parses the Annex-B NAL types,
and three `request_oyna_keyframe` calls two seconds apart over about 17 s.

| Build | Chunks flagged keyframe | Of those, real IDR (NAL 5) |
| --- | --- | --- |
| Before | 12 | 1 (the encoder's first frame); the 11 requested ones were NAL 1 |
| After | 12 | 12 |

Other hosts, read in code (not measured): the macOS host forces keyframes with
`kVTEncodeFrameOptionKey_ForceKeyFrame` (`Encoder.swift`) and the Android host with
`MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME` (`ScreenHostService.requestKeyframe`), both
the documented mechanisms. The Windows wrapper was the odd one out.

Not measured: HEVC through WebCodecs after the fix; see tile-hevc-webcodecs-2026-10-26.md.
Anyone running the Windows host needs to rebuild it to pick the fix up.
