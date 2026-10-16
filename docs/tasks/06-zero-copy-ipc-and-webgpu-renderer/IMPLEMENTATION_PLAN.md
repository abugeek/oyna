# Task 06: Zero-Copy Binary IPC & WebGPU Lanczos3 + CAS Renderer

## 1. Objective
Fix **BUG-05** (high CPU usage, main-thread stalls, and frame rate cap on 1080p/1440p/4K streams) by replacing JSON Base64 frame serialization (`mac-frame-update` events + `atob()` + byte-by-byte JS loops) with **Tauri v2 raw binary `Channel` streaming** and implementing a true hardware-accelerated **WebGPU (`navigator.gpu`) renderer** with a 6×6 Lanczos3 + Contrast Adaptive Sharpening (CAS) shader in [`ui/src/shaders/retina_lanczos.wgsl`](../../../ui/src/shaders/retina_lanczos.wgsl) (plus automatic WebGL2 / Canvas2D `ImageBitmap` fallback).

---

## 2. Root-Cause Analysis (Current Rendering & IPC Bottleneck)

### 2.1 Base64 + JSON Serialization Overhead in Rust (`decoder.rs` L69, L82, L102, L126)
Every decoded rectangle in [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs) allocates a `String` via `BASE64.encode(&rgba)` (33% size inflation), wraps it in a `DirtyRect` struct, and serializes it into a JSON string via `app.emit("mac-frame-update", ...)` in [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L116–123).
- For a single 1080p frame (`1920 × 1080 × 4 = 8.29 MB` RGBA), this allocates `~11.1 MB` of Base64 strings in Rust, serializes `11.1 MB` of JSON over WebView2 IPC, and parses `11.1 MB` of JSON on the browser main thread.

### 2.2 Main-Thread `atob()` + `charCodeAt` Loop in `MacViewport.tsx` (L52–60)
In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (L52–60):
```tsx
      for (const rect of event.payload.rects) {
        const binary = atob(rect.rgba_base64);
        const bytes = new Uint8ClampedArray(binary.length);
        for (let i = 0; i < binary.length; i++) {
          bytes[i] = binary.charCodeAt(i);
        }
        const imgData = new ImageData(bytes, rect.width, rect.height);
        ctx.putImageData(imgData, rect.x, rect.y);
      }
```
Running `binary.charCodeAt(i)` 8.3 million times per 1080p frame (or 33.1 million times per 4K frame) in JavaScript on the UI main thread blocks input events (`mousemove`, `keydown`) for `35–90ms` per frame!

### 2.3 Unused Stub Shader (`ui/src/shaders/retina_lanczos.wgsl`)
[`ui/src/shaders/retina_lanczos.wgsl`](../../../ui/src/shaders/retina_lanczos.wgsl) is never imported anywhere in `ui/src/`, and its fragment shader (`L27–30`) is a 1-line stub (`return textureSample(mac_texture, mac_sampler, in.uv);`) rather than an actual Lanczos3 resampling filter.

---

## 3. Target Architecture: Binary Frame Channel + WebGPU Pipeline

```mermaid
sequenceDiagram
    participant RFB as Rust FrameDecoder (crates/rfb-protocol)
    participant Sess as Tauri Session (src-tauri/src/session.rs)
    participant Chan as Tauri v2 Binary IPC Channel (ArrayBuffer)
    participant GPU as WebGPU Renderer (ui/src/components/WebGpuViewport.tsx)

    RFB->>Sess: Vec<RawDirtyRect> (Vec<u8> RGBA, zero Base64)
    Sess->>Chan: Packed Binary Batch Header + Dirty Rect Payloads (tauri::ipc::Response)
    Chan->>GPU: ArrayBuffer (Zero JSON/Base64 parsing)
    GPU->>GPU: device.queue.writeTexture() for each dirty sub-rectangle
    GPU->>GPU: Render Pass -> retina_lanczos.wgsl (Lanczos3 + CAS Sharpening)
```

### Binary Frame Batch Wire Format (Over `tauri::ipc::Channel`)
Pack all dirty rectangles from a single `FramebufferUpdate` message into a single contiguous `Vec<u8>` sent via `tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>` (received as `ArrayBuffer` in TypeScript):

| Offset | Type | Field | Description |
| :--- | :--- | :--- | :--- |
| `0..2` | `u16` (LE) | `frame_width` | Current remote framebuffer width |
| `2..4` | `u16` (LE) | `frame_height` | Current remote framebuffer height |
| `4..6` | `u16` (LE) | `rect_count` | Number of dirty rectangles in this batch |
| `6..8` | `u16` (LE) | `flags` | Bit 0: `is_keyframe`, Bit 1: `is_resized` |
| **Per Rect** | | | Repeated `rect_count` times: |
| `+0..2` | `u16` (LE) | `x` | Dirty rect X coordinate |
| `+2..4` | `u16` (LE) | `y` | Dirty rect Y coordinate |
| `+4..6` | `u16` (LE) | `w` | Dirty rect width |
| `+6..8` | `u16` (LE) | `h` | Dirty rect height |
| `+8..8+(w*h*4)` | `[u8]` | `rgba_bytes` | Raw RGBA8 pixel bytes (`w * h * 4` bytes) |

---

## 4. Step-by-Step Implementation Plan

### Step 1: Replace `DirtyRect.rgba_base64: String` with `Vec<u8>` in `crates/rfb-protocol`
1. In [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (L47–53), change `DirtyRect`:
   ```rust
   #[derive(Debug, Clone)]
   pub struct DirtyRect {
       pub x: u16,
       pub y: u16,
       pub width: u16,
       pub height: u16,
       pub rgba: Vec<u8>,
   }
   ```
2. In [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs), remove `BASE64.encode(...)` from encodings `0` (Raw), `1` (CopyRect), `6` (Zlib), and `16` (ZRLE), passing the `Vec<u8>` directly into `DirtyRect { x, y, width: w, height: h, rgba }`.
3. Add a helper `pub fn pack_binary_frame_batch(frame_w: u16, frame_h: u16, rects: &[DirtyRect]) -> Vec<u8>` that serializes the binary wire format above with a single pre-sized `Vec::with_capacity(...)` allocation.

### Step 2: Stream Binary Batches via Tauri v2 `Channel` in `src-tauri`
1. Update `connect_mac` (or add `subscribe_frame_stream(mac_id: String, on_frame: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>)`) in [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) and [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs).
2. In `session.rs`, instead of `app.emit("mac-frame-update", ...)`, pack the dirty rects with `pack_binary_frame_batch` and send via `on_frame.send(tauri::ipc::InvokeResponseBody::Raw(packed_bytes))`.

### Step 3: Implement Real Lanczos3 + Contrast Adaptive Sharpening (CAS) in `ui/src/shaders/retina_lanczos.wgsl`
Upgrade [`ui/src/shaders/retina_lanczos.wgsl`](../../../ui/src/shaders/retina_lanczos.wgsl) to implement:
1. A uniform buffer `ViewportUniforms { src_size: vec2<f32>, dst_size: vec2<f32>, sharpness: f32, filter_mode: u32 }` (`0 = Bilinear`, `1 = Bicubic Catmull-Rom`, `2 = Lanczos3 + CAS`).
2. Mathematical `sinc(x) * sinc(x / 3.0)` Lanczos3 kernel sampling across the source texel neighborhood when downscaling Retina/4K framebuffers onto lower-DPI displays, paired with FidelityFX-style Contrast Adaptive Sharpening (CAS) so small IDE/terminal fonts remain razor-sharp without ringing artifacts.

### Step 4: Implement `WebGpuViewport` with Automatic Canvas2D Fallback (`ui/src/components/MacViewport.tsx`)
1. On component mount, check `navigator.gpu?.requestAdapter()`:
   - **Primary Path (WebGPU)**:
     - Create `GPUDevice`, configure `<canvas>` with `context.configure({ device, format: navigator.gpu.getPreferredCanvasFormat(), alphaMode: "opaque" })`.
     - Create `GPUTexture` of size `[width, height]` with format `"rgba8unorm"` and usage `GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST`.
     - On each incoming binary `ArrayBuffer` from the Tauri `Channel`:
       - Parse the 8-byte batch header and loop through each rect with a `DataView` / `Uint8Array` subarray view (zero copy!).
       - Call `device.queue.writeTexture({ texture, origin: { x: rect.x, y: rect.y, z: 0 } }, rgbaSubarray, { bytesPerRow: rect.w * 4, rowsPerImage: rect.h }, { width: rect.w, height: rect.h, depthOrArrayLayers: 1 })`.
       - Schedule a single `requestAnimationFrame` render pass drawing the full-screen quad through `retina_lanczos.wgsl`.
   - **Fallback Path (Canvas2D for older GPUs/drivers without WebGPU)**:
     - Still use the zero-copy binary `ArrayBuffer` from the Tauri `Channel` (`new Uint8ClampedArray(buffer, byteOffset, byteLen)`), completely eliminating `atob()` and `charCodeAt()`.

---

## 5. Verification & Acceptance Criteria
- [ ] Zero Base64 encoding/decoding (`BASE64.encode` / `atob`) occurs on the frame update path.
- [ ] Streaming a 1920×1080 or 2560×1440 desktop at 60fps uses `<3%` main-thread JS CPU time (down from `>60%`).
- [ ] Users can toggle scaling quality (`Lanczos3 Retina Sharp`, `Bicubic`, `Pixel-Perfect Nearest`) in the viewport HUD.
- [ ] Fallback to Canvas2D works automatically if WebGPU is unavailable in the environment.
