# Task 05: RFB Protocol Resilience, Hardware Cursor, Dynamic Resize & Session Lifecycle

## 1. Objective
Fix **BUG-04** (all latent protocol and session-lifecycle defects discovered during the codebase audit) to make `crates/rfb-protocol` and `src-tauri/src/session.rs` rock-solid against stream corruption, resolution changes, network drops, reconnects, and cursor/clipboard synchronization.

---

## 2. Root-Cause Analysis (Protocol & Session Bugs Discovered in Audit)

### 2.1 Single-Pass `flate2::Decompress` Truncation Corrupts Zlib/ZRLE Streams (`decoder.rs` L90–118)
In [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs):
```rust
// Lines 110-118 (ZRLE)
let max_uncompressed = (w as usize) * (h as usize) * 5 + 8192;
let mut decompressed = vec![0u8; max_uncompressed];
let before_out = self.zrle_stream.total_out();
self.zrle_stream
    .decompress(&compressed, &mut decompressed, FlushDecompress::Sync)
    .map_err(|e| RfbError::Decode(format!("ZRLE decompress error: {e}")))?;
let produced = (self.zrle_stream.total_out() - before_out) as usize;
decompressed.truncate(produced);
```
**Why this is a critical bug**:
- `flate2::Decompress::decompress` is a low-level `zlib` wrapper that is **not guaranteed to consume all input bytes in a single call**, especially if `compressed` spans multiple internal deflate blocks or if `decompressed` fills up (`Status::BufError`).
- Because `zrle_stream` and `zlib_stream` maintain a **persistent sliding-window dictionary** across the entire RFB connection, failing to consume 100% of `compressed` (`total_in() - before_in < compressed.len()`) leaves unconsumed bytes behind and permanently desynchronizes the dictionary for every subsequent frame!
- Furthermore, in `decoder.rs` (L324–340), ZRLE subencodings `17..=127` are decoded as 1-byte-per-pixel unpacked palettes, whereas in RFC 6143 Section 7.7.6 subencodings `17..=127` and `129` are unused/reserved. If an invalid subencoding is encountered, it must return a descriptive `RfbError::Decode` rather than silently advancing `cursor` by an arbitrary amount.

### 2.2 `ContinuousUpdates (-313)` Advertised But Never Enabled (`lib.rs` L175 & L314)
- In [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (L175), `connect_split` advertises `Encoding::ContinuousUpdates (-313)` to the server, and `read_next_event` (L314) parses message type `150` (`ServerEvent::ContinuousUpdatesEnded`).
- However, `RfbWriter` **never sends Client Message Type `150` (`EnableContinuousUpdates`)** when `ServerEvent::ContinuousUpdatesEnded` arrives! Instead, `session.rs` (L57, L86–89) falls back to polling `request_framebuffer_update(true)` every `16ms`, adding up to 16ms + 1 RTT of unnecessary latency on every frame.

### 2.3 Ignored `Resized`, `Cursor`, and `CursorMoved` Events (`session.rs` L101–114 & `MacViewport.tsx`)
1. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L101–113):
   - `DecodedUpdate::Resized { width, height }` (emitted on `DesktopSize (-223)` and `ExtendedDesktopSize (-308)`) is matched by `_ => {}` and **discarded**! Neither `RfbWriter.width/height` nor the React UI `<canvas width={width} height={height}>` is updated when the remote screen changes resolution!
   - `DecodedUpdate::Cursor(c)` emits `"mac-cursor-update"`, which `MacViewport.tsx` **never listens for**!
   - `DecodedUpdate::CursorMoved { x, y }` is matched by `_ => {}` and discarded!
2. In [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs) (L157–182):
   - When `RichCursor (-239)` has `w == 0 || h == 0` (server requesting invisible cursor), `MacViewport.tsx` keeps showing the default browser arrow cursor on top of the remote cursor.

### 2.4 Zombie Tasks on Reconnect & Silent Remote Disconnects (`main.rs` L38 & `session.rs` L95–137)
1. **Task Leak on Reconnect**: In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (L38):
   ```rust
   state.sessions.lock().await.insert(mac_id, handle);
   ```
   If `mac_id` was already in `state.sessions`, `insert` replaces the old `MacSessionHandle` without sending `SessionCommand::Disconnect`, leaving the old reader task running until TCP timeout while both old and new tasks emit `"mac-frame-update"` for the same `mac_id`!
2. **UI Never Notified When Remote Disconnects**: In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L96):
   ```rust
   while let Ok(event) = reader.read_next_event().await { ... }
   ```
   When `read_next_event()` returns `Err` (remote machine rebooted, slept, or closed connection), the reader task silently exits without notifying the writer task or emitting a `"peer-connection-state"` event to the UI! The UI badge stays green (`LIVE`) forever.

### 2.5 Disconnected Clipboard Sync (`main.rs` L156 & `session.rs` L125)
- `send_clipboard_to_mac` and `"mac-clipboard-update"` exist in Rust, but the frontend never calls or listens to them, and no OS clipboard bridge is wired.

---

## 3. Step-by-Step Implementation Plan

### Step 1: Loop `flate2::Decompress` Until All Compressed Input Is Consumed (`crates/rfb-protocol/src/decoder.rs`)
Create a helper method `decompress_exact_stream(decomp: &mut Decompress, input: &[u8]) -> Result<Vec<u8>, RfbError>` in `decoder.rs`:
```rust
fn decompress_stream_chunk(
    decomp: &mut Decompress,
    compressed: &[u8],
    initial_cap: usize,
) -> Result<Vec<u8>, RfbError> {
    let mut out = Vec::with_capacity(initial_cap);
    let mut in_offset = 0usize;
    let mut temp = [0u8; 65536];

    while in_offset < compressed.len() {
        let before_in = decomp.total_in();
        let before_out = decomp.total_out();
        let status = decomp
            .decompress(&compressed[in_offset..], &mut temp, FlushDecompress::Sync)
            .map_err(|e| RfbError::Decode(format!("zlib stream error: {e}")))?;
        let consumed = (decomp.total_in() - before_in) as usize;
        let produced = (decomp.total_out() - before_out) as usize;
        in_offset += consumed;
        if produced > 0 {
            out.extend_from_slice(&temp[..produced]);
        }
        if consumed == 0 && produced == 0 && matches!(status, flate2::Status::Ok | flate2::Status::BufError) {
            break;
        }
    }
    Ok(out)
}
```
Use `decompress_stream_chunk` for both `Encoding::Zlib (6)` and `Encoding::Zrle (16)`.

### Step 2: Implement `ContinuousUpdates (-313)` Push Streaming (`crates/rfb-protocol` & `src-tauri/src/session.rs`)
1. Add `pub async fn enable_continuous_updates(&mut self, enable: bool, x: u16, y: u16, w: u16, h: u16) -> Result<(), RfbError>` to `RfbWriter` (`crates/rfb-protocol/src/lib.rs`):
   - Writes `[150u8, u8::from(enable), x_hi, x_lo, y_hi, y_lo, w_hi, w_lo, h_hi, h_lo]` (`10` bytes).
2. In `src-tauri/src/session.rs`:
   - When the reader task receives `ServerEvent::ContinuousUpdatesEnded`, send an internal command `SessionCommand::EnableContinuousUpdates { width, height }` to the writer task, which calls `writer.enable_continuous_updates(true, 0, 0, width, height).await` and disables the `16ms` polling fallback (or reduces polling to a `500ms` keepalive/thumbnail cadence when in background mode!).

### Step 3: Wire Dynamic Resolution Resize (`DesktopSize -223` & `ExtendedDesktopSize -308`)
1. When `DecodedUpdate::Resized { width, height }` is decoded in `session.rs`:
   - Send `SessionCommand::UpdateDimensions { width, height }` to the writer task so `writer.width = width; writer.height = height;` and request a non-incremental refresh (`request_framebuffer_update(false)`).
   - Emit `"peer-resized"` event (`{ mac_id, width, height }`) to the frontend.
2. In `ui/src/App.tsx`:
   - Listen to `"peer-resized"` and update the corresponding `peer.width` and `peer.height` in React state so `<MacViewport>` dynamically adjusts `<canvas width={width} height={height} />`.

### Step 4: Wire 0ms Local Hardware Cursor (`RichCursor -239`)
1. In `ui/src/components/MacViewport.tsx`:
   - Listen to `"mac-cursor-update"` (`CursorUpdatePayload`).
   - Convert the decoded RGBA cursor sprite (`width`, `height`, `hotspot_x`, `hotspot_y`) into an offscreen `<canvas>` PNG data URL (`toDataURL("image/png")`) and apply it to the viewport canvas style:
     `cursor: \`url(${cursorDataUrl}) ${hotspot_x} ${hotspot_y}, default\``.
   - If `width === 0 || height === 0`, set `cursor: "none"`.

### Step 5: Fix Session Lifecycle, Clean Reconnect & Bidirectional Clipboard
1. **Clean Shutdown on Reconnect (`src-tauri/src/main.rs`)**:
   - In `connect_mac`, before inserting the new `MacSessionHandle`, check `if let Some(old) = state.sessions.lock().await.remove(&mac_id)` and send `SessionCommand::Disconnect` so the previous TCP connection and tasks terminate cleanly.
2. **Coordinate Reader & Writer Termination + Emit Connection Status (`src-tauri/src/session.rs`)**:
   - Use a shared `tokio::sync::Notify` or `CancellationToken` between the reader task and writer task of `MacSessionHandle`.
   - When `reader.read_next_event().await` returns `Err(e)`:
     - Notify the writer task to exit immediately.
     - Emit `"peer-disconnected"` (`{ mac_id, reason: e.to_string() }`) to the frontend.
   - In `ui/src/App.tsx`, listen to `"peer-disconnected"` and set `connected: false` (and offer optional automatic reconnect with exponential backoff).
3. **Wire Bidirectional Clipboard Sync (`ui/src/App.tsx` + `src-tauri`)**:
   - On window focus (`window.addEventListener("focus", ...)`), read `navigator.clipboard.readText()` (if changed since last sync) and invoke `send_clipboard_to_mac`.
   - Listen to `"mac-clipboard-update"` in `App.tsx` and write `event.payload.text` to `navigator.clipboard.writeText()`.

---

## 4. Unit & Property Tests (`crates/rfb-protocol`)
Add comprehensive unit tests in `crates/rfb-protocol/src/decoder.rs`:
1. `test_zrle_subencoding_0_raw_tile`
2. `test_zrle_subencoding_1_solid_tile`
3. `test_zrle_subencoding_2_to_16_packed_palette`
4. `test_zrle_subencoding_128_plain_rle_multi_byte_run`
5. `test_zrle_subencoding_130_to_255_palette_rle`
6. `test_multi_chunk_zlib_decompression_over_64kb`
7. `test_blit_rect_out_of_bounds_clipping`

---

## 5. Verification & Acceptance Criteria
- [ ] All 7+ unit tests in `crates/rfb-protocol/src/decoder.rs` pass via `cargo test -p orchardpane-rfb-protocol`.
- [ ] Changing resolution on the remote machine dynamically updates the OrchardPane viewport canvas dimensions without reconnecting.
- [ ] Remote cursor renders via local CSS hardware cursor with 0ms motion latency.
- [ ] Disconnecting the remote machine or clicking **Reconnect** cleanly closes the old socket and updates the UI status badge within `<200ms`.
- [ ] Copying text on Windows and pressing `⌘+V` on the remote Mac (and vice versa) syncs clipboard text seamlessly.
