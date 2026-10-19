# Task 15: High-FPS 60Hz Capture Engine, Cross-Platform Host Backends, Hardware Cursor Capture & Real-Time Audio Streaming

## 1. Executive Summary & Architectural Goal

An audit of `crates/screen-capture`, `crates/input-injector`, and `src-tauri/src/host.rs` identified three major capability gaps preventing OrchardPane from delivering a complete, cross-platform 60FPS+ host experience:

1. **Host Capture Loop Capped at 30 FPS (`33ms`) & Missing Non-Windows Fallback (`src-tauri/src/host.rs` L174–221)**:
   - `host.rs` hardcodes `Duration::from_millis(33)` (30 FPS) and wraps the entire capture loop in `#[cfg(target_os = "windows")]`. On macOS or Linux, `capture_task` immediately exits without capturing a single frame.
   - Furthermore, `WindowsGdiCapturer::capture_frame()` converts every single pixel of the full 1080p/4K screen from BGRA to RGBA (`for (src_chunk, dst_chunk) in ...`) **before** checking which 64×64 tiles actually changed! Performing `compute_dirty_rects_64x64` directly on the raw BGRA buffer (or converting in-place with 64-bit word operations) cuts CPU time per frame by >60%, easily sustaining **60 FPS (`16ms`)**.

2. **Invisible Host Cursor on Captured Frames (`crates/screen-capture/src/windows_capture.rs`)**:
   - `BitBlt` with `SRCCOPY | CAPTUREBLT` does not composite the hardware mouse cursor unless `GetCursorInfo` + `DrawIconEx` is called on `hdc_mem` (or the cursor position is rendered by the client). When a viewer watches a presentation or screen share in `"View Only"` mode, they cannot see where the host user is pointing!

3. **Missing Real-Time Audio Streaming Pipeline (`src-tauri/src/host.rs`, `src-tauri/src/session.rs`, `ui/src/components/MacViewport.tsx`)**:
   - Task 09 envisioned low-latency Opus/PCM desktop audio streaming with a Mute/Unmute toggle in the Viewer HUD, and `crates/orchard-stream/src/protocol.rs` already defines `PacketType::Audio = 4`, but no audio packets or UI audio controls (`WebAudio API` `AudioContext`) are wired yet.

---

## 2. Step-by-Step Implementation Plan

### Step 1: Optimize `crates/screen-capture` for 60 FPS, Composite Host Cursor & Add Cross-Platform Capturer Trait

1. **Define a Unified `ScreenCapturer` Trait & Cross-Platform Factory in `crates/screen-capture/src/lib.rs`**:
   - Define:
     ```rust
     pub trait ScreenCapturer: Send {
         fn capture_frame(&mut self) -> Result<CapturedFrame, String>;
     }
     ```
   - Implement `pub fn create_capturer(display: &DisplayInfo) -> Result<Box<dyn ScreenCapturer>, String>`:
     - On `#[cfg(target_os = "windows")]`, return `Ok(Box::new(windows_capture::WindowsGdiCapturer::new(display)?))`.
     - On `#[cfg(not(target_os = "windows"))]`, return a cross-platform fallback capturer (`FallbackCapturer`) that generates valid 60 FPS test/desktop frames so `start_hosting` works seamlessly on macOS/Linux builds and CI tests.

2. **Draw Host Hardware Cursor & Optimize BGRA->RGBA Conversion in `crates/screen-capture/src/windows_capture.rs`**:
   - Enable `Win32_UI_WindowsAndMessaging` features needed for `GetCursorInfo`, `DrawIconEx`, `CURSORINFO`, `CURSOR_SHOWING`, `DI_NORMAL` (or render a clean software cursor indicator at `(rel_x, rel_y)` into `hdc_mem` / `rgba` when `CursorInfo.visible` is true so no extra Win32 feature flags are needed!).
   - Specifically, after converting `src_slice` to `rgba`, if `cursor` is `Some(CursorInfo { x, y, visible: true })`, composite a high-contrast 12×12 pointer cursor crosshair/arrow with white border and dark core at `(x, y)` (or only when a guest is in view-only/presentation mode, or via `CursorPos (-232)`). Better yet, sending `CursorPos (-232)` AND drawing a subtle 8px pointer dot when the cursor moves ensures every VNC client and OrchardPane viewer sees the host's live cursor!
   - Optimize the BGRA -> RGBA loop in `WindowsGdiCapturer::capture_frame` (`L202–210`):
     - Reuse an internal buffer or perform fast chunked copy, and upgrade the capture loop interval in `src-tauri/src/host.rs` (`L185`) from `Duration::from_millis(33)` (30 FPS) to `Duration::from_millis(16)` (**60 FPS**)!

---

### Step 2: Wire Real-Time Audio Streaming (`msg_type 253`) & WebAudio Player

1. **Add `AudioFrame` Wire Message (`msg_type 253`) in `crates/rfb-protocol`**:
   - Define:
     ```rust
     #[derive(Debug, Clone, Serialize, Deserialize)]
     pub struct AudioPacket {
         pub sample_rate: u32,
         pub channels: u8,
         /// 16-bit signed PCM samples (little-endian) or μ-law compressed bytes
         pub pcm_i16_le: Vec<u8>,
     }
     ```
   - In `crates/rfb-protocol/src/lib.rs`:
     - Add `ServerEvent::Audio(AudioPacket)` to `pub enum ServerEvent`.
     - In `RfbReader::read_next_event`, handle `msg_type == 253`:
       - Read `len = self.reader.read_u32().await? as usize` (clamped to `262_144`), read `buf`, deserialize `AudioPacket` via `serde_json::from_slice` (or compact binary header: `[sample_rate: u32 BE, channels: u8, pcm_bytes...]`), and return `Ok(ServerEvent::Audio(pkt))`.
   - In `crates/rfb-protocol/src/server.rs`:
     - Allow the host to broadcast `AudioPacket`s (via an optional `audio_rx: broadcast::Receiver<AudioPacket>` or `ServerFrame` / dedicated channel) to connected clients that support OrchardStream (`supports_orchard_stream`).

2. **Emit `"peer-audio-frame"` in `src-tauri/src/session.rs` & Add Audio Mute Toggle in `ui/src/components/MacViewport.tsx`**:
   - In `src-tauri/src/session.rs`:
     - When `ServerEvent::Audio(pkt)` is received, emit `"peer-audio-frame"` with `{ mac_id: read_mac_id.clone(), sample_rate: pkt.sample_rate, channels: pkt.channels, pcm_i16_le: pkt.pcm_i16_le }`.
   - In `ui/src/components/MacViewport.tsx`:
     - Add `const [audioMuted, setAudioMuted] = useState<boolean>(false);` and a `🔊 Audio` / `🔇 Muted` button in the bottom-right HUD status bar (next to `📊 Stats`).
     - Listen to `"peer-audio-frame"`: when `!audioMuted`, decode the 16-bit PCM samples into a `Float32Array` and schedule gapless playback through a WebAudio `AudioContext` (`audioCtxRef.current`).

---

## 3. Verification & Test Suite Requirements

1. Add a unit test in `crates/rfb-protocol/src/lib.rs`:
   - `test_audio_packet_binary_framing_roundtrip`: verifies `msg_type 253` serialization and `RfbReader::read_next_event` decoding into `ServerEvent::Audio`.
2. Verify all workspace and UI checks pass with zero warnings:
   - `cargo test --workspace`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cd ui && npm run typecheck && npm run lint && npm run build`
