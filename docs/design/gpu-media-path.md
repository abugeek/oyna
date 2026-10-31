# The media path: GPU-resident, hardware codecs, present on arrival

Status: **binding for every phase and platform** (owner decision, 2026-10-31).
Every plan that touches capture, encode, transport of frames, decode or
presentation must follow it. Context: [../architecture.md](../architecture.md),
[phase-1-mac-mini-from-windows.md](phase-1-mac-mini-from-windows.md).

## The rules

**R1 — Pixels never leave the GPU.** From capture to encoder input, and from
decoder output to the screen, frames stay in GPU memory: no CPU readback, no
CPU colour conversion, no CPU scaling, no CPU compositing. Colour conversion
and scaling happen in fixed-function hardware (encoder input converter, video
processor, display overlay) or a GPU shader.

**R2 — Zero GPU copies by default.** The encoder reads the captured surface
itself; the display reads the decoder's surface itself. A GPU-side copy is
allowed only when an API forces it, and only if it is in the exception register
below with its cost.

**R3 — Hardware codecs at the lowest public level.** Each platform's and each
GPU vendor's own encoder/decoder interface, called directly. Operating-system
media frameworks (Media Foundation, Java `MediaCodec`, `AVSampleBufferDisplayLayer`)
are fallbacks only. A software codec is a last resort, never silent: the UI says so.

**R4 — The bitstream is written once per side, plus only what a decoder API
forces.** Host: the encoder's output buffer is read once, by the step that
packetizes and encrypts it into datagrams (encryption must write anyway, so
that write is the copy); format fixes such as AVCC→Annex-B are done inside that
same pass, not in a separate buffer. Viewer: each datagram is decrypted once,
directly into its place in the frame (a pooled reassembly buffer that is handed
to the decoder without another copy: wrapped as a `CMBlockBuffer` on Apple, or a
`AMediaCodec` input buffer dequeued ahead of time on Android). Where the
decoder API owns its input memory and gives no way to fill it ahead of time
(D3D11VA's `GetDecoderBuffer`), one more copy into that memory is allowed and
registered. No `to_vec()`, no `Data`/`ByteArray` hops, no extra process or
loopback hop.

**R5 — No CPU–GPU round trip per frame.** Ordering between capture, encode,
decode and present uses GPU fences, events or the API's own completion
callbacks. Never a blocking `Map` to "wait for the GPU", never a busy wait.

**R6 — Present on arrival.** A decoded frame is shown as soon as its decode
completes: no presentation queue, no timestamp scheduling, at most one frame
waiting for the display, latest frame wins (desk mode drops late frames).
Flip-model or direct-to-layer presentation; hardware overlay planes where the
display supports the decoder's format; tearing allowed in full screen when the
person chooses lowest latency.

**R7 — No allocation per frame, real-time threads.** All media buffers come
from pools sized at session start; capture/encode/send and receive/decode/
present run on dedicated threads at the platform's real-time or highest
interactive priority.

**R8 — Measured, not assumed.** Every build reports the counters below; a
change that raises one needs an exception-register entry and review.

## Per platform and hardware

| Platform / GPU | Capture | Encode (host) | Decode (viewer) | Present (viewer) |
|---|---|---|---|---|
| **Windows · NVIDIA** | DXGI Desktop Duplication (dirty/move rects used for still detection); Windows Graphics Capture only where duplication is unavailable | **NVENC** (`nvEncodeAPI`, D3D11 interface) reading the captured texture directly (registered resource), async mode with completion events | **D3D11VA** (`ID3D11VideoDecoder`) with our own bitstream parsing (`crates/bitstream`) | DXGI flip-model swap chain (composition for WinUI), frame-latency waitable, max latency 1; **NV12 overlay plane (MPO)** when `CheckOverlaySupport` allows, else `ID3D11VideoProcessor` YUV→RGB blit; tearing in full screen on request |
| **Windows · AMD** | same | **AMF** directly, D3D11 surface input | D3D11VA | same |
| **Windows · Intel** | same | **oneVPL** directly, D3D11 surface input | D3D11VA | same |
| **Windows · Qualcomm (ARM64)** | same | No public vendor SDK: Media Foundation hardware MFT **with D3D11 input** (`IMFDXGIDeviceManager`), never CPU readback | D3D11VA | same |
| **Hybrid laptops (iGPU + dGPU)** | capture on the adapter that owns the output | encode on that same adapter; cross-adapter copy only if it has no encoder (register entry) | decode on the adapter that drives the window's display | present on that adapter |
| **macOS (Apple silicon, Intel Macs)** | **ScreenCaptureKit** delivering IOSurface-backed NV12 (`420v`) buffers, `queueDepth` 3 | **VideoToolbox** low-latency encoder reading the same `CVPixelBuffer`; output read straight from the `CMBlockBuffer` | **VideoToolbox** `VTDecompressionSession`, Metal-compatible NV12 output | **Metal**: `CVMetalTextureCache` → `CAMetalLayer`, present on decode completion (`displaySyncEnabled` off for lowest latency), not `AVSampleBufferDisplayLayer` |
| **iOS / iPadOS** | ReplayKit broadcast extension (view-only sharing; Apple's only option) → VideoToolbox | VideoToolbox | VideoToolbox | Metal `CAMetalLayer` with `CAMetalDisplayLink` (ProMotion) |
| **Android (Qualcomm, MediaTek, Exynos, Tensor)** | `MediaProjection` → `VirtualDisplay` rendering into the encoder's input surface (Kotlin only for consent and the surface) | **NDK `AMediaCodec`** from Rust, input surface, vendor low-latency keys; output buffer pointer read by Rust directly | **NDK `AMediaCodec`** from Rust, `KEY_LOW_LATENCY` and vendor keys | decoder renders into the `SurfaceView`'s `ANativeWindow` (hardware overlay via SurfaceFlinger), released immediately |
| **Linux (Phase 4)** | PipeWire with DMA-BUF | VA-API / NVENC / Vulkan Video encode from the DMA-BUF | VA-API or Vulkan Video | DMA-BUF → Vulkan swap chain, mailbox mode |

Additions decided on 2026-10-31 (plans 10–12):

- **Present without any GPU pass** where the OS allows it: the Windows
  Composition Swapchain API presenting D3D11VA textures directly (spike P1),
  `CALayer.contents` = decoder IOSurface on Apple (Phase 3 viewers); VRR
  displays refresh on our frame (plan 11).
- **Slices leave before the frame is done** where the encoder exposes partial
  output (NVENC sub-frame write; AMF/oneVPL per spike P3). VideoToolbox has no
  public per-slice output: an honest limit for Mac hosts.
- **Input and cursor never wait for video or TCP:** input travels over UDP with
  redundancy (TCP mirror as fallback) and the cursor is drawn by the viewer
  OS's hardware cursor plane at the local mouse position (plan 10).
- **The radio is tuned for sessions:** Windows Wi-Fi media streaming mode and
  qWAVE marking, ECN/L4S where the network supports it, optional AWDL quieting
  on the Mac (plan 10).
- **The encoder is told where text is:** dirty/move rects and a GPU text map
  drive QP/emphasis maps on NVENC/AMF/oneVPL; one-frame size cap on all
  encoders; HEVC 4:4:4 where both ends support it (plan 11).
- **Frontier work** (plan 12): scroll/drag reprojection, beam racing with
  phase lock, a GPU-only lossless text layer, motion-only super-resolution;
  each gated by measurements.

**Colour (decided 2026-10-31):** sRGB end to end in Phase 1. Capture asks the
OS for sRGB (ScreenCaptureKit `colorSpaceName`; Desktop Duplication is sRGB
for SDR desktops), streams are tagged BT.709 primaries and matrix with the
sRGB transfer function, and viewers present in sRGB. The conversion from a P3
Mac display happens in the display pipeline (R1). Display P3 and HDR are
negotiated in Phase 3 game mode.

Audio follows the same idea with each OS's lowest-latency path: WASAPI
`IAudioClient3` shared low-latency period, Core Audio `AudioUnit`, AAudio
(MMAP where available); Opus is encoded/decoded in Rust.

## Exception register (the only allowed copies and waits)

| Where | What | Why it cannot be avoided | Cost bound |
|---|---|---|---|
| Host send | One CPU write of the bitstream into datagrams | Encryption (AES-GCM) and FEC must write output | ≤ 1 × encoded size per frame |
| Viewer receive | One CPU write of each datagram into its place in the frame | Decryption writes | ≤ 1 × encoded size per frame |
| Viewer, Windows D3D11VA | One more CPU write of the frame into the driver's bitstream buffer | `GetDecoderBuffer` memory is only valid between `DecoderBeginFrame` and `DecoderEndFrame` on the decode thread | ≤ 1 × encoded size per frame (a few hundred KB at most; ~0.05 ms) |
| Loss recovery | FEC reconstructs missing shards into the frame buffer | Parity math writes the recovered bytes | only for lost shards |
| Text layer (plan 12 R3), host | The packetizer reads the GPU-encoded tile buffer once (mapped readback of the compressed tiles, not pixels) | Datagrams are built on the CPU; this is the tile path's single bitstream write | ≤ compressed tile bytes per frame; only when the text layer is on |
| Super-resolution (plan 12 R4), viewer | One video-processor (or shader) pass to upscale the decoded frame | The upscale itself is the work; it replaces the plain scaling pass | one GPU pass per frame, only while SR is on |
| Hybrid GPU host without an encoder on the output's adapter | Cross-adapter texture copy | Hardware topology | one GPU copy per frame; logged once |
| Desktop Duplication | Encode must finish before `ReleaseFrame`, or one GPU copy into a ring if the encoder is slower than a frame | Duplication owns the texture | GPU copy only when encode time > frame interval |
| Software codec fallback | CPU pixels | No hardware codec for the negotiated format | shown in the UI; never chosen while a hardware codec exists |
| Platform internals | Copies inside ScreenCaptureKit, ReplayKit, the compositor | Out of our control | not counted |

## How it is measured (R8)

Every host and viewer exposes `MediaPathStats` per session (in the metrics
snapshot and the debug overlay), reset every second:

| Counter | Target |
|---|---|
| CPU pixel bytes touched per frame | 0 |
| GPU copies per frame (outside the register) | 0 |
| Blocking CPU–GPU waits per frame | 0 |
| CPU writes of bitstream per frame | host ≤ 1; viewer ≤ 1, or ≤ 2 with D3D11VA (register) |
| Heap allocations per frame on media threads (steady state) | 0 |
| Frames waiting for present after decode | ≤ 1 |
| Stage timestamps: capture, encode start/end, first/last datagram sent, first/last received, decode submit/complete, present | logged per frame in debug, p50/p95 per second |

Enforcement:

- Counters are incremented at every copy, `Map`, readback or allocation site
  on the media path, so a new one shows up in the numbers.
- Steady-state tests run the sender and receiver under a counting allocator
  and fail on any allocation per frame.
- Hardware tests (`#[ignore]`, run on the rig) assert the counters for each
  capture/encode/decode backend.
- Each phase report includes GPU traces (PIX/GPUView on Windows, Instruments
  Metal System Trace on Apple, Perfetto on Android) for one session.
- Code review: a change that adds a copy, readback, `Map`, `to_vec()` or a
  queue on the media path is refused unless it adds a register entry.

## Where today's code breaks the rules (audit, 2026-10-31)

| # | Where (verified) | Violation | Fix | Plan |
|---|---|---|---|---|
| W1 | `crates/windows-host/src/capture.rs` WMF path (~line 1630: `CopyResource` to staging + `Map(D3D11_MAP_READ)`), `wmf.rs` | AMD/Intel frames read back to the CPU before encoding (R1, R3) | AMF / oneVPL direct; Media Foundation fallback with D3D11 input only | 09 M8 |
| W2 | `capture.rs` ~1550–1585: 1×1 `CopySubresourceRegion` + `Map` after `Flush` | CPU waits for the GPU every frame (R5) | `ID3D11Fence` / `ID3D11Query(EVENT)` or the encoder's own input sync | 09 M9 |
| W3 | `capture.rs` ~1484, 1513, 1515, 1543: full-frame `CopyResource` into the encoder texture | GPU copy every frame (R2) | Encode from the captured texture before release; ring only per the register | 09 M9 |
| W4 | `capture.rs` ~903, ~1624: `lock.as_slice().to_vec()` of the NVENC bitstream | Extra copy + allocation per frame (R4, R7) | Packetize from the locked bitstream, unlock after | 09 M9 |
| W5 | `capture.rs` ~471–747: WGC worker process sends encoded frames to the parent over loopback TCP | Extra process hop, copies, syscalls (R4) | In-process Desktop Duplication as primary; WGC in-process where needed | 09 M9 |
| W6 | `crates/oyna-transport/src/sender.rs:489` `FrameData::Owned(data.to_vec())` | Copy + allocation per frame (R4, R7) | Borrowed path (already exists, line ~525) everywhere, pooled datagram buffers | 09 M9 |
| M1 | `macos-host/.../Encoder.swift` `makeStagingBlock` + `Data` | Bitstream copied before packetizing (R4) | Rust host packetizes from the `CMBlockBuffer` | 09 M2 |
| M2 | `macos-host/.../CoreListener.swift` loopback proxy (`OYI2`) | Every TCP byte copied through a second socket | Engine serves TLS directly | 09 M1–M5 |
| V1 | `src-tauri/src/stream_client.rs` → webview (WebCodecs) | Frames cross IPC into JavaScript | WinUI native path | 03, 04 |
| V2 | `src-tauri/native-video-windows/*.cpp` Media Foundation decoder | OS framework layer that can queue (R3, R6) | D3D11VA direct | 04 M5–M6 |
| V3 | `macos-client/.../main.swift`, `docs/ios-client/Sources/Video/VideoPresenter.swift`, `src-tauri/native-video/OynaNativeVideo.mm`: `AVSampleBufferDisplayLayer` | Timestamp-scheduled queue before display (R6) | VideoToolbox → Metal direct present | Phase 3 native renderers |
| A1 | `android-client/.../ScreenHostService.kt:767` `ByteArray(info.size)` per frame | Encoder output copied into the Java heap, then JNI (R4, R7) | NDK `AMediaCodec` in Rust | after Phase 1 |
| A2 | `android-client/.../VideoDecoder.kt:248` concatenates arrays per frame | Copy + allocation per frame (R4, R7) | NDK `AMediaCodec` in Rust | after Phase 1 |

## Phase placement

- **Phase 1:** Windows viewer (03, 04: D3D11VA, composition swap chain, MPO,
  present on arrival), Mac host (09: ScreenCaptureKit NV12 → VideoToolbox →
  packetizer), Windows host W1–W6 (09 M8–M9), transport W6, the counters and
  tests above.
- **Phase 3:** Metal renderers on Mac, iPhone and iPad (V3).
- **After Phase 1 (Android work):** A1–A2 through the NDK.
- **Phase 4:** Linux per the matrix.
