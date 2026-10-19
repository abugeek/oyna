# Task 11: Host Server Fixes — Capture Thread Shutdown, Persistent ZRLE Stream, Pixel Format & Input Injector

## 1. Objective
Fix five real-world functional bugs in the newly created **Host Mode** pipeline across [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs), [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs), [`crates/screen-capture/src/windows_capture.rs`](../../../crates/screen-capture/src/windows_capture.rs), and [`crates/input-injector/src/lib.rs`](../../../crates/input-injector/src/lib.rs).

---

## 2. Root-Cause Analysis of Host Mode Defects

### Defect 1: `WindowsGdiCapturer` Blocking Thread Never Terminates on `stop_hosting()` (`src-tauri/src/host.rs` L172–218 & L310)
- In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs) (L172):
  ```rust
  let capture_task = tokio::task::spawn_blocking(move || {
      ...
      loop {
          let start = std::time::Instant::now();
          match capturer.capture_frame() { ... }
          ...
      }
  });
  ```
- In `stop_hosting()` (`L310`), the code calls `session.capture_task.abort();`.
- **Why this fails**: In Tokio, `JoinHandle::abort()` **cannot cancel a `spawn_blocking` OS thread** once it has started executing! And `stop_notify` (`L166`) is never checked inside the `loop`!
- **Consequence**: Clicking **"Stop Sharing"** leaves the `WindowsGdiCapturer` thread running forever in the background at 30 FPS, leaking CPU and GDI device contexts (`HDC`/`HBITMAP`), and starting Host Mode a second time spawns a second concurrent capture loop!
- **Fix**:
  - Replace `stop_notify: Arc<Notify>` with `stop_flag: Arc<AtomicBool>`.
  - Change the capture loop condition from `loop` to `while !stop_flag.load(Ordering::Relaxed)`.
  - In `stop_hosting()`, set `session.stop_flag.store(true, Ordering::SeqCst)`.

### Defect 2: Red & Blue Channels Are Inverted When Viewing an OrchardPane Host (`windows_capture.rs:205` + `server.rs:629` + `decoder.rs:62`)
- **Why colors are inverted**:
  1. `WindowsGdiCapturer::capture_frame` ([`windows_capture.rs`](../../../crates/screen-capture/src/windows_capture.rs) L205–210) swaps GDI's native `BGRA` bytes into `RGBA` (`dst[0] = R, dst[1] = G, dst[2] = B`).
  2. `handle_client_session` ([`server.rs`](../../../crates/rfb-protocol/src/server.rs) L629) sends those `RGBA` bytes directly over the wire without checking the client's `SetPixelFormat`.
  3. Meanwhile, `OrchardPane` Client ([`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) L210) requests `PixelFormat::bgra32_little_endian()` (`red_shift: 16, green_shift: 8, blue_shift: 0`, i.e., `[B, G, R, X]` in memory), and [`decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs) (L62) calls `bgra_to_rgba_in_place` which swaps byte `0` and byte `2`!
  4. Because both the capturer AND the decoder swap `B` and `R`, the two swaps cancel out into `BGRA` on the client `<canvas>`, inverting Red and Blue across the entire remote screen!
- **Fix**:
  - Parse the client's `SetPixelFormat` message (`msg_type == 0`) in [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) (L506–512) and store `client_wants_bgra: Arc<AtomicBool>` (default `false` per `ServerInit` `rgba32_little_endian`, set to `true` when `red_shift == 16 && blue_shift == 0`).
  - In the server writer loop, when `client_wants_bgra` is `true`:
    - For `Raw (0)` and `Zlib (6)`: swap `R` and `B` (`[B, G, R, 255]`) so `decoder.rs` (`bgra_to_rgba_in_place`) decodes exact `RGBA` colors.
    - For `ZRLE (16)`: `read_cpixel` in `decoder.rs` (`L237–244`) expects 3-byte `CPIXEL` in `[B, G, R]` order (`b = data[0], g = data[1], r = data[2]`). Update `encode_zrle_rect` in `server.rs` (`L158`, `L210`, `L244`) to emit `[rgba[off + 2], rgba[off + 1], rgba[off]]` (`[B, G, R]`) so `encode_zrle_rect` and `decode_zrle_tiles` round-trip with 100% color accuracy!

### Defect 3: Host Server Ignores Client Encodings & Uses Stateless Zlib for ZRLE (`crates/rfb-protocol/src/server.rs` L257 & L629)
- **Why this is broken**:
  1. `server.rs` (L629–643) always encodes every rectangle as uncompressed `Encoding::Raw (0)`, never calling `encode_zrle_rect` even when the client advertises `Encoding::Zrle (16)` in `SetEncodings`!
  2. In `encode_zrle_rect` (`L257`), creating `ZlibEncoder::new(Vec::new(), Compression::default())` and calling `.finish()` on every rectangle writes a **new zlib header + Adler32 trailer (`Z_FINISH`)** on every rect. Standard RFB ZRLE decoders (including `FrameDecoder.zrle_stream` in `decoder.rs`) use a **single continuous `flate2::Compress` stream flushed with `FlushCompress::Sync`** across the lifetime of the connection!
- **Fix**:
  1. Track the client's supported encodings (`supports_zrle: AtomicBool`, `supports_continuous: AtomicBool`) inside `SetEncodings` (`msg_type == 2`, `L513–525`).
  2. Maintain a persistent `zrle_compressor: flate2::Compress` inside the client writer task in `server.rs`, passing `&mut zrle_compressor` into `encode_zrle_rect_stream(...)` using `FlushCompress::Sync`.
  3. Also handle Client Message Type `150` (`EnableContinuousUpdates`, 9 bytes after type byte) in `server.rs` (`L504`) so the reader stream never loses framing when an OrchardPane client enables continuous updates!

### Defect 4: `set_guest_permission` Does Not Update `event_task`'s Local Map (`src-tauri/src/host.rs` L225 & L337)
- **Why this is broken**:
  - `event_task` (`host.rs:225`) maintains a private `let mut permissions: HashMap<String, GuestPermission>` that is only updated on `ClientConnected` (`L235`).
  - When the host user clicks **"View Only / Control Allowed"** in the UI, `set_guest_permission` (`L345`) updates `session.server_handle.guests.lock().await`, **not** `event_task`'s `permissions` map!
- **Fix**:
  - Remove the duplicate `permissions` map in `event_task` and read `view_only` directly from `session.server_handle.guests.lock().await` (or share a single `Arc<Mutex<HashMap<String, GuestPermission>>>` between `ActiveHostSession` and `event_task`).
  - Also, in `kick_guest` (`host.rs:328`), store a per-guest `Arc<Notify>` disconnect handle in `GuestInfo` (or a map in `HostServerHandle`) so clicking **Kick** actually closes the guest's TCP socket in `server.rs`, rather than just removing the row from the UI map while the guest stays connected!

### Defect 5: Typo in `InputInjector::release_all()` Presses Middle Mouse Button Down Instead of Releasing (`crates/input-injector/src/lib.rs` L276)
- In [`crates/input-injector/src/lib.rs`](../../../crates/input-injector/src/lib.rs) (L275–277):
  ```rust
  if (self.last_button_mask & 2) != 0 {
      inputs.push(make_mouse_input(0, 0, MOUSEEVENTF_MIDDLEDOWN, 0));
  }
  ```
- **Fix**: Replace `MOUSEEVENTF_MIDDLEDOWN` with `MOUSEEVENTF_MIDDLEUP` on line 276!

---

## 3. Verification & Acceptance Criteria
- [ ] Add a round-trip unit test in `crates/rfb-protocol/src/server.rs` (`test_zrle_encode_decode_multi_rect_roundtrip`) that encodes 3 consecutive rectangles using persistent `Compress` (`FlushCompress::Sync`) and decodes them with `FrameDecoder::decode_rect`, asserting exact `[R, G, B, 255]` pixel equality.
- [ ] Starting and stopping Host Mode repeatedly terminates the `WindowsGdiCapturer` thread within `<50ms`.
- [ ] Clicking **Kick** on a connected guest immediately closes their TCP stream.
- [ ] `InputInjector::release_all` uses `MOUSEEVENTF_MIDDLEUP`.
