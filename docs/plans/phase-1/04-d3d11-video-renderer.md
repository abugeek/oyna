# 04 — D3D11 video renderer and native audio

Decision: D3 (media stays native, never enters C#).
Dependencies: none for M1–M2; 03-M3 for M3–M4. Used by 03-M7.

## Goal

Hardware decode straight to a swap chain inside a WinUI `SwapChainPanel`, with
frame pacing, correct scaling and colour, device-loss recovery, and Opus audio
through WASAPI, all on native threads fed directly by the Rust session.

**User-visible outcome:** the session window shows the Mac's desktop crisp at
1:1 when the window matches the stream, smooth at 60 fps, with sound.

**Non-goals:** HDR / 10-bit (Phase 3); 120 fps tuning (Phase 3); the WebGPU
Lanczos path (`ui/src/shaders/retina_lanczos.wgsl`) stays Tauri-only; software
decode fallback beyond what Media Foundation provides; replacing the presenter
in Tauri.

## Current state (verified)

- `src-tauri/native-video-windows/OrchardNativeVideoWindows.cpp` (1,342 lines),
  compiled by `src-tauri/build.rs` with `cc` and linked to `mfplat mf mfuuid d3d11 d3d10 dxgi ole32 user32 gdi32`.
  - Decoder MFT for H.264 ES, HEVC ES (Annex B) and AV1 (`FCC('AV01')`), with an
    `IMFDXGIDeviceManager` (`MF_SA_D3D11_AWARE`), NV12 output.
  - `ID3D11VideoProcessor` NV12 → BGRA.
  - Device `D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT` (line ~470).
  - **Swap chain:** `CreateSwapChainForHwnd` (line ~552) on an owned
    `WS_POPUP` window (line ~1164) floated over the webview.
  - C ABI (lines 1089–1284): `orchard_native_video_win_{set_log_fn,
    set_input_callback, set_key_callback, set_relative_callback,
    set_present_callback, set_relative, create, destroy, set_frame,
    set_visible, configure, reset, push, stats}`.
- Rust side: `src-tauri/src/native_video_windows.rs` (430 lines) holds a single
  global handle (`static HANDLE`), routes overlay input back into Tauri events,
  tracks present latency per PTS.
- Audio: viewer audio is decoded in the webview (WebCodecs `AudioDecoder`,
  `ui/src/lib/opusAudio.ts`). Rust has an Opus *encoder* (`opus-rs` in
  `crates/windows-host`) and uses `opus-decoder` only as a dev-dependency.

## Design

### `crates/win-presenter` (new, Windows-only, no Tauri)

- Move the C++ file unchanged into `crates/win-presenter/native/` with a
  `build.rs` (same `cc` flags and libraries). Rust wrapper `Presenter` with a
  safe API; `#![allow(unsafe_code)]` only in `ffi.rs`, each block documented
  (`undocumented_unsafe_blocks = deny`).
- **Instances, not globals:** the wrapper holds a handle per session; the
  global statics move into the Tauri adapter that keeps today's single-window behaviour.
- **Two surface modes:**
  - `SurfaceTarget::PopupOver(HWND)`: today's path, used by Tauri.
  - `SurfaceTarget::Composition`: new `orchard_native_video_win_create_composition(...)`
    uses `IDXGIFactory2::CreateSwapChainForComposition` (flip-sequential,
    BGRA8, 2 buffers, `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`),
    returns the `IDXGISwapChain1*` for `ISwapChainPanelNative::SetSwapChain`.
    No HWND, no input hooks (WinUI handles input).
- New C ABI: `orchard_native_video_win_create_composition`,
  `orchard_native_video_win_swap_chain` (AddRef'd pointer),
  `orchard_native_video_win_resize(w, h, dpi_scale)` (calls `ResizeBuffers`
  on the render thread; panel composition scale applied with
  `IDXGISwapChain2::SetMatrixTransform` for exact 1:1 pixels),
  `orchard_native_video_win_device_lost` (query).

### Threads and pacing

- **Decode/render thread** per presenter (already in the C++; one `std::thread`
  with a bounded queue of access units). `push` copies the access unit into a
  pooled buffer (no per-frame heap allocation; pool of 8 × max AU size, grown on demand).
- **Pacing:** wait on the frame-latency waitable object (max latency 1), present
  the newest decoded frame, drop older ones (desk mode favours latency over
  smoothness). `Present(0, 0)` with `DXGI_PRESENT_ALLOW_TEARING` off in windowed mode.
- **Present callback** (`set_present_callback`, PTS) feeds the viewer metrics
  (present latency p50/p95) as today.

### Scaling and colour

- Stream size == panel pixel size → video processor blits 1:1 (no filtering).
- Otherwise the video processor scales (driver-quality bilinear/bicubic). With
  05 the host follows the window, so scaling is the exception.
- Colour: BT.709 limited range input (VideoToolbox/NVENC defaults), set with
  `VideoProcessorSetStreamColorSpace1`; output sRGB full range. The host's
  colour tags are logged on first frame; mismatches are a 07/08 check.

### Recovery

- `DXGI_ERROR_DEVICE_REMOVED/RESET` from `Present` or decode → recreate device,
  decoder and swap chain on the render thread; tell C# the new swap-chain pointer
  through `SessionEvent::SurfaceReplaced`; Rust requests a keyframe.
- Decoder error (`MF_E_*`) on a frame → drop until next keyframe, request one
  (current behaviour, kept).
- Resolution change in the stream (05 viewport, display switch) → `configure`
  resets the decoder; no window flash: last frame stays until the first new one presents.

### Native audio (in `crates/viewer`, Windows module)

- Opus decode with the pure-Rust `opus-decoder` crate (already vetted in
  `crates/windows-host` dev-dependencies) or `opus-rs` if it decodes;
  decided by a small benchmark in M4 (decode 20 ms stereo frame < 0.2 ms).
- PCM (encoding 1) passes through.
- WASAPI shared mode via `IAudioClient3::InitializeSharedAudioStream` at the
  engine's minimum period (typically 10 ms → 2.67 ms where supported),
  event-driven render thread with `AvSetMmThreadCharacteristicsW("Pro Audio")`.
- Jitter buffer: target 40 ms, adaptive 20–80 ms, driven by packet PTS (same
  model as `android-client/.../PlaybackClock.kt`); drift corrected by dropping
  or duplicating 1 ms.
- Default device changes (`IMMNotificationClient`) → reopen on the new device.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Move C++ into `crates/win-presenter`, safe Rust wrapper, per-instance handles; Tauri's `native_video_windows.rs` uses it. No behaviour change. | `cargo test -p orchardpane-win-presenter` (create/destroy headless with WARP device in CI); workspace tests; `npm run check:ipc` | Tauri native video path on the PC → Mac mini unchanged |
| M2 | Composition mode + resize/DPI + waitable pacing; a tiny Win32 test harness (`examples/composition.rs` with a DirectComposition visual) | Unit: resize sequence, swap-chain pointer refcount; WARP in CI | Harness shows a test stream 1:1 at 100/150/200% DPI |
| M3 | `crates/viewer` `VideoTarget::Native(Presenter)`: access units go Rust → presenter with no copy into C#; device-lost recovery; `SurfaceReplaced` event | Unit with a fake presenter: keyframe requested after reset | WinUI session window (03-M7) 1440p60 HEVC; force device loss with `dxcap -forcetdr` |
| M4 | WASAPI player + Opus decode + jitter buffer in `crates/viewer` | Unit: jitter buffer, drift correction, decode benchmark (`cargo bench` or `#[test] #[ignore]` timing) | Music from the Mac plays without clicks for 10 min; A/V offset ≤ 40 ms |
| M5 | Metrics: decode time, present latency, dropped frames, audio underruns in `StreamMetricsSnapshot`; session pill "stats" view | Unit: metric windows | Numbers recorded in the phase report |

## File map

New: `crates/win-presenter/{Cargo.toml, build.rs, src/lib.rs, src/ffi.rs,
src/presenter.rs, native/OrchardNativeVideoWindows.cpp, examples/composition.rs}`;
`crates/viewer/src/audio_windows.rs`, `crates/viewer/src/jitter.rs`,
`crates/viewer/src/video_target.rs`.

Modified: `Cargo.toml` (member); `src-tauri/build.rs` (stop compiling the C++
itself); `src-tauri/Cargo.toml` (depend on `orchardpane-win-presenter` on
Windows); `src-tauri/src/native_video_windows.rs` (adapter over the crate);
`crates/viewer/Cargo.toml` (Windows deps: `windows` features for
`Win32_Media_Audio`, `Win32_System_Threading`, `opus-decoder`).

Moved: `src-tauri/native-video-windows/OrchardNativeVideoWindows.cpp` →
`crates/win-presenter/native/` (git mv, then edits in M2).

## Test plan

- Unit/CI: WARP device lets `windows-latest` create the device, video processor
  and composition swap chain without a GPU; decoder MFT tests need hardware and
  are `#[ignore]` with a rig script.
- Hardware: RTX 5070 (NVDEC through MF), plus one Intel/AMD iGPU laptop if available.
- Measure: decode + present latency p95 (≤ 8 ms at 1440p60 is the budget inside
  the 35 ms glass-to-glass target); dropped frames per minute; audio underruns;
  idle GPU usage with a still stream (should be ~0, no presents without new frames).

## Compatibility and rollback

No wire change. Tauri keeps the popup mode with the same C ABI behaviour; IPC
table unchanged. Rollback: the Tauri adapter can keep compiling the old file
from its old path if M1 is reverted.

## Risks

- `CreateSwapChainForComposition` + MF decoder output format mismatch on some
  drivers → keep video processor conversion to BGRA (already there).
- `opus-decoder` quality/perf unknown in production → M4 benchmark; fallback
  `opus-rs` decoder or Media Foundation Opus MFT where present.
- WARP lacks video decode → decode tests are rig-only.

## Open questions / decisions for the user

- **Q1** Desk mode drops late frames to keep latency (recommended) — or prefer
  smoothness with a one-frame queue? Recommended: drop, revisit in game mode.
