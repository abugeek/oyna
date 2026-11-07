# 09 — Native renderers on Mac, iPad/iPhone, Android and Windows

Roadmap Phase 3 item "native renderers on Mac, iPad and Android"; P7 (one Swift
Metal renderer). Binding: [gpu-media-path.md](../../design/gpu-media-path.md)
R1–R8. Spike G-S4 gates the Apple design. Prerequisite for 08 (high refresh)
and 10 (HDR).

## Goal

Every viewer decodes with the platform's lowest-level hardware decoder and
presents the decoder's own surface on decode completion, with no CPU copy, so
120–240 fps and 10-bit HDR are possible.

**User-visible outcome:** lower and steadier latency, especially on the Mac
(today's `CGImage` path), and lower battery use on iPad and phones.

**Non-goals:** new codecs; super-resolution or reprojection.

## Current state (verified)

| Viewer | Decode | Present | Gap to the standard |
|---|---|---|---|
| Mac | `VTDecompressionSession` | `VTCreateCGImageFromCVPixelBuffer` → `CGImage` in the layer, per frame (`ViewerRenderer.swift`) | R1/R2: a CPU-side image per frame |
| iPad/iPhone | VideoToolbox | `AVSampleBufferDisplayLayer` (`VideoPresenter.swift`) | R3 fallback; timestamp scheduling (R6) |
| Android | Java `MediaCodec` (`VideoDecoder.kt`), `KEY_LOW_LATENCY` | `SurfaceView`, vsync-aligned release | R3: Java API instead of NDK `AMediaCodec` from Rust; R4 `ByteArray` hops |
| Windows (WinUI) | Media Foundation decoder MFT (`OynaNativeVideoWindows.cpp`) | D3D11 flip-model swap chain, `B8G8R8A8` | R3: MFT instead of D3D11VA; BGRA blit instead of an NV12 overlay plane |

## Design

### Apple: one renderer (`apple-client-core/Sources/OynaRender`)

- Decode: `VTDecompressionSession` with
  `kVTDecompressionPropertyKey_RealTime`, output `420v` (SDR) or `x420`
  (10-bit, plan 10), IOSurface-backed, Metal-compatible.
- Input (R4): datagrams decrypted into a pooled reassembly buffer wrapped as a
  `CMBlockBuffer` with a custom block source (no `Data` copy); Rust owns the
  pool via `core-ffi`.
- Present (choice by G-S4):
  - **A (default):** `CVMetalTextureCache` → one Metal render pass (YUV→RGB with
    the stream's matrix, scale to the drawable) → `CAMetalLayer`
    (`framebufferOnly`, `maximumDrawableCount = 2`, `displaySyncEnabled = false`
    on Mac in game mode) presented from the decode-completion callback.
  - **B (if G-S4 shows lower latency and correct colour):** `CALayer.contents =
    IOSurface` of the decoded buffer, no GPU pass at all (the compositor
    converts). Kept for SDR desk mode where it wins.
- Pacing: Mac `CAMetalDisplayLink` (macOS 14+) / iOS `CAMetalDisplayLink` only
  to learn the next vsync for telemetry and frame-rate range; presentation is
  still on arrival, latest wins (R6).
- Used by `macos-host/App` (Devices… session window) and `ios-client`; the old
  paths stay behind `OYNA_APPLE_RENDERER=legacy` until plan 13 signs off, then
  are deleted.

### Android: decode from Rust (R3, R4)

- Move decoding to NDK `AMediaCodec` in Rust (`crates/oyna-transport` already
  has JNI receivers): the reassembler writes into an input buffer dequeued ahead
  of time, the codec renders to the `SurfaceView`'s `ANativeWindow`, and
  `AMediaCodec_releaseOutputBufferAtTime` uses the vsync-aligned time.
  Kotlin keeps the `Surface` lifecycle and settings only.
- Vendor low-latency keys (`vendor.qti-ext-dec-low-latency.enable`,
  `vendor.low-latency.enable`, MediaTek and Exynos equivalents) set when the
  codec lists them.
- **Gate:** switch the default only when the Rust path measures equal or
  better decode+present p95 on the Honor phone and the panel; the Kotlin path
  remains as a fallback for devices where the NDK path fails to configure.

### Windows: D3D11VA and overlay planes

- Decode with `ID3D11VideoDecoder` + a new `crates/bitstream` for HEVC/H.264
  parameter-set and slice-header parsing (designed in Phase 1 plan 04 M5/M6,
  **not built yet** — this plan builds it) instead of the MFT; registered exception for the
  `GetDecoderBuffer` copy (R4).
- Present: NV12 (P010 for HDR) decoder texture on a hardware overlay plane
  (MPO) when `CheckOverlaySupport` allows; else `ID3D11VideoProcessor` blit to
  the swap chain. The MFT path stays as fallback for GPUs without D3D11VA
  profiles.

### Counters (R8)

Every renderer reports per frame: receive → decode submit, decode time, decode
done → present, present → displayed (where the OS tells us: `CAMetalLayer`
presented handler, `SurfaceControl` / `Choreographer`, DXGI frame statistics),
and dropped-as-late counts, into the existing telemetry.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `OynaRender` Swift module: decode + present option A, counters | XCTest: decode a recorded HEVC/H.264 clip to an offscreen layer, frame checksums | — |
| M2 | Mac session window on `OynaRender` | — | Mac viewer ← PC at 1440p60/120: decode→present p95 vs the `CGImage` baseline |
| M3 | iOS on `OynaRender` | XCTest as M1 on device | iPad: same comparison vs `AVSampleBufferDisplayLayer` |
| M4 | Option B experiment per G-S4, kept if it wins | — | numbers recorded |
| M5 | Android NDK decoder from Rust behind a setting | Rust unit tests on the buffer pool; JNI smoke test | phone + panel comparison; default flipped only if it wins |
| M6 | Windows D3D11VA + overlay plane behind a setting | `crates/bitstream` tests; presenter tests | PresentMon: overlay/independent-flip on the rig; latency vs MFT |
| M7 | Remove legacy Apple paths after plan 13 sign-off | — | — |

## Failure and recovery

- Metal device lost / decoder session invalid (sleep, GPU switch on Intel Macs)
  → recreate session, request a keyframe (existing path).
- D3D11VA profile missing → MFT path, shown in the stats overlay as
  "decoder: Media Foundation".
