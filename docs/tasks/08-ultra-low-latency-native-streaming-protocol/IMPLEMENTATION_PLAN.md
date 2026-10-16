# Task 08: OrchardStream — Ultra-Low-Latency Native Streaming & Broadcasting Engine

## 1. Objective
Deliver the **highest visual quality, lowest latency (<5ms LAN), and most bandwidth-efficient screen sharing engine in its class** when streaming between two devices running OrchardPane (e.g., sharing a Windows PC screen to another Windows PC or Mac at 1080p/1440p/4K 60–144Hz).

While **RFB 3.8 / VNC (`:5900`)** (Tasks 05 & 07) provides universal agentless compatibility with macOS built-in Screen Sharing and legacy VNC servers, traditional TCP-based VNC cannot match hardware GPU video + modern UDP/QUIC transport for high-motion 4K desktop sharing or 1-to-many LAN broadcasting. **OrchardStream** introduces a dual-stack architecture that automatically upgrades OrchardPane-to-OrchardPane sessions to a next-generation hybrid streaming protocol.

---

## 2. Why Existing Remote Desktop Apps Fall Short (And How OrchardStream Beats Them)

| Competitor / Protocol | Primary Weakness | How **OrchardStream** Solves It |
| :--- | :--- | :--- |
| **TightVNC / UltraVNC / RealVNC** | CPU-only zlib/JPEG encoding over single TCP stream; head-of-line blocking; 15–30fps cap at 4K; no audio. | GPU zero-copy capture + QUIC datagrams/streams + hardware NVENC/AMF/QSV/VideoToolbox + WebGPU Lanczos3 rendering. |
| **Parsec / Moonlight** | Designed for gaming (chroma 4:2:0 subsampling blurs red/blue IDE text on dark backgrounds); Windows-host-only or requires proprietary cloud account login. | **Hybrid Chroma 4:4:4 + Lossless Text Tile Overlay**; 100% local LAN peer-to-peer with zero cloud account required; works as Host on Windows, macOS, and Linux. |
| **TeamViewer / AnyDesk** | Heavyweight background services, commercial nag screens, relay latency, poor multi-monitor Stage Manager workflow. | Lightweight single binary (`<10MB`), instant LAN multicast/unicast, native multi-peer Stage Manager & Edge Portal. |

---

## 3. OrchardStream Hybrid Architecture (`crates/orchard-stream`)

```mermaid
flowchart LR
    subgraph Capture["1. GPU Frame Acquisition"]
        DXGI["DXGI / ScreenCaptureKit\nGPU Texture (BGRA8 / NV12 / YUV444)"]
        CLASS["Tile Content Classifier\n(64x64 Motion vs Static Text Detector)"]
    end

    subgraph Encode["2. Hybrid Dual-Path Encoder"]
        HW["Path A: Hardware Video Encoder\n(NVENC / AMF / QSV / VideoToolbox)\nHEVC / AV1 / H.264 Low-Latency P-Frames"]
        LOSSLESS["Path B: Lossless Text Refinement\n(Zstd + Delta BGRA for Static/Subpixel Text Tiles)"]
    end

    subgraph Transport["3. QUIC + Multicast Transport (quinn)"]
        UNI["Unicast QUIC (TLS 1.3, 0-RTT)\n- Control/Input Stream (Priority 0)\n- Lossless Tile Stream\n- Unreliable Datagrams (Real-Time Video/Audio)"]
        MCAST["LAN Broadcast Mode (1-to-Many)\nUDP Multicast + Reed-Solomon FEC"]
    end

    DXGI --> CLASS
    CLASS -->|"High Motion / Video"| HW
    CLASS -->|"Static UI / Crisp Code Text"| LOSSLESS
    HW --> UNI
    LOSSLESS --> UNI
    HW --> MCAST
```

### Key Algorithmic Innovations

1. **Content-Adaptive Hybrid Encoding (Video + Lossless Text Refinement)**:
   - Pure video encoders (H.264/HEVC 4:2:0) compress full-screen motion (scrolling, video playback, 3D viewports) into a fraction of a megabit, but 4:2:0 chroma subsampling slightly softens 1px colored syntax-highlighted code in IDEs.
   - Pure tile encoders (ZRLE / Zstd) keep text 100% bit-exact lossless, but spike bandwidth during full-screen video or window dragging.
   - **OrchardStream combines both**:
     - **During motion**: Streams ultra-low-latency hardware-encoded H.264/HEVC/AV1 `Intra-Refresh` P-frames (zero B-frame delay, `<2ms` encode time).
     - **120ms after a 64×64 tile settles (stops moving)**: Sends a tiny background **Lossless Zstd 4:4:4 RGBA refinement tile** for dirty text regions so static desktop/code text becomes **100% mathematically lossless** within 120ms of stopping a scroll!
     - If the GPU supports native **HEVC 4:4:4 / AV1 4:4:4** hardware encoding, enables 4:4:4 directly in hardware.

2. **QUIC Transport (`quinn` crate) with Prioritized Channels & Zero Head-of-Line Blocking**:
   - **Stream 0 (Highest Priority, Reliable)**: Mouse pointer coordinates, keyboard events, and cursor shape updates—never blocked behind a large video keyframe!
   - **QUIC Datagrams / Per-Frame Unidirectional Streams**: Video frames and Opus audio packets. If a packet is lost on Wi-Fi, the next frame doesn't stall waiting for TCP retransmission; the encoder uses reference-frame invalidation (RFI) or intra-refresh.
   - **Stream 2 (Background Priority, Reliable)**: Clipboard sync and drag-and-drop file transfer chunks.
   - **Built-in TLS 1.3 Encryption**: Every OrchardStream connection is end-to-end encrypted with TLS 1.3 and authenticated via pinned peer certificate fingerprints + SPAKE2 / Argon2id password/PIN verification.

3. **Efficient 1-to-Many LAN Screen Broadcasting (Presentation / Classroom / Studio Mode)**:
   - When the host enables **Broadcast Mode**, OrchardStream encodes the screen **once** on the GPU and transmits RTP/QUIC-framed packets over a local multicast group (`239.255.77.88:5991`) with lightweight XOR / Reed-Solomon Forward Error Correction (FEC) (plus unicast fallback for Wi-Fi APs that filter multicast).
   - 10+ Windows/Mac viewers on the same LAN can watch a 4K60 presentation while the host PC's CPU/GPU and network upload only work as hard as streaming to a single viewer!

---

## 4. Step-by-Step Implementation Plan

### Step 1: Create `crates/orchard-stream` with QUIC Transport (`quinn` + `rustls`)
1. Add `crates/orchard-stream` to the workspace with dependencies:
   - `quinn = "0.11"`, `rustls = "0.23"`, `rcgen = "0.13"` (for self-signed peer identity certificates), `zstd = "0.13"`, `lz4_flex = "0.11"`.
2. Define the multiplexed channel protocol:
   - `ControlMessage` (Handshake, Auth, DisplayConfig, InputEvent, QoSFeedback, Ping/Pong RTT).
   - `VideoPacket` (`frame_id: u64`, `codec: VideoCodec`, `is_keyframe: bool`, `timestamp_us: u64`, `payload: Bytes`).
   - `LosslessTilePacket` (`frame_id: u64`, `x: u16`, `y: u16`, `w: u16`, `h: u16`, `zstd_bgra: Bytes`).

### Step 2: Implement Fast Zstd + SIMD Delta-Tile Codec (Zero External Driver Baseline)
1. Implement `ZstdDeltaTileEncoder` and `ZstdDeltaTileDecoder` in `crates/orchard-stream/src/tile_codec.rs`:
   - Computes XOR delta between the current 64×64 tile and the previous frame's 64×64 tile at `(x, y)` (for subtle cursor/blinking-caret/typing changes, 98% of bytes in the XOR delta are `0x00`!).
   - Compresses the XOR delta with `zstd` level 1 (or `lz4_flex` in Ultra-Low-Latency mode at `>4 GB/s` per core).
   - Achieves **5–8× faster encoding and 30–50% smaller payloads than RFC 6143 ZRLE/Zlib** with zero GPU codec dependencies!

### Step 3: Implement Hardware GPU Video Encoder / Decoder Pipeline
1. **Windows Hardware Encoding (`MediaFoundation` / NVENC / AMF / QSV)**:
   - Use `windows` crate `Win32::Media::MediaFoundation` (`IMFTransform` Hardware MFT with `CODECAPI_AVLowLatencyMode = TRUE`, `eAVEncCommonRateControlMode_CBR`/`LowDelayVBR`, `0` B-frames) accepting DXGI `ID3D11Texture2D` surfaces directly on the GPU without copying raw frames to system RAM!
2. **macOS Hardware Encoding (`VideoToolbox`)**:
   - `VTCompressionSession` with `kVTVideoEncoderSpecification_EnableLowLatencyRateControl` and `kVTCompressionPropertyKey_RealTime = kCFBooleanTrue`.
3. **Frontend / Client Hardware Decoding**:
   - In the Tauri WebView2 / WebKit frontend, feed incoming `H.264` / `HEVC` / `AV1` NAL units directly into the browser's hardware **`WebCodecs API` (`VideoDecoder`)**, which decodes directly into a GPU-backed `VideoFrame` imported straight into WebGPU via `device.importExternalTexture()`!
   - Composite any incoming `LosslessTilePacket` (Zstd 4:4:4 text refinement tiles) onto the overlay texture in `retina_lanczos.wgsl`.

### Step 4: Implement Adaptive Congestion Control & Quality Mode Presets
Add real-time closed-loop feedback (`QoSFeedback` sent every 250ms from viewer to host reporting `decode_time_ms`, `jitter_ms`, `packet_loss_pct`, and `rtt_ms`):
- Expose 4 user-selectable Quality Presets in the UI:
  1. **Ultra Text / Pixel-Perfect (4:4:4 Lossless)**: Prioritizes instant Zstd/LZ4 delta tiles + lossless refinement for coding and CAD.
  2. **Balanced Adaptive (Default)**: Hardware 60fps video during motion + automatic 120ms lossless text refinement when stationary.
  3. **High-Framerate Competitive (120Hz / 144Hz Low-Latency)**: Prioritizes sub-5ms frame delivery for video editing and 3D work.
  4. **LAN Broadcast (1-to-Many Multicast)**: Enables UDP multicast + FEC so multiple peers can watch simultaneously.

---

## 5. Verification & Acceptance Criteria
- [ ] Connecting two OrchardPane instances automatically negotiates `OrchardStream (QUIC)` while falling back seamlessly to `RFB 3.8 (:5900)` when connecting to agentless macOS Screen Sharing or third-party VNC servers.
- [ ] Static code/text on a 4K Windows-to-Windows stream renders 100% pixel-identical to the source display via lossless tile refinement.
- [ ] End-to-end glass-to-glass latency over Gigabit Ethernet / Wi-Fi 6 measures `<8ms` at 1080p60 and `<14ms` at 4K60.
- [ ] Enabling **LAN Broadcast Mode** allows 3+ viewers to watch the host screen simultaneously with constant host CPU/GPU usage.
