# Task 16: Fix `OynaXorZstd (-320)` Keyframe Sync, Wire Disconnect UI, and Host-to-Guest Clipboard (`ServerCutText`)

## 1. Objective
Fix a critical frame-desynchronization edge case in the newly added `Encoding::OynaXorZstd (-320)` encoder when a non-incremental `FramebufferUpdateRequest(incremental=0)` arrives after Frame 1, wire the existing `disconnect_mac` Tauri command into the sidebar/header/Command Palette UI (plus surface connection errors clearly), and complete **Host-to-Guest clipboard synchronization** (`ServerCutText`, `msg_type 3`).

---

## 2. Root-Cause Audit (From Tasks 13–15 Execution Review)

### 2.1 Critical `prev_client_rgba` Desynchronization in `encode_oyna_xor_rect` (`crates/rfb-protocol/src/server.rs`)
- In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) (lines 344–406), `encode_oyna_xor_rect` unconditionally computes an XOR delta against `prev_client_rgba` and sets `flags = 0x01 | ...` (`is_xor_delta = true`).
- On Frame 1, this works only by coincidence because both the server's `prev_client_rgba` and the client's `RfbDecoder::canvas_rgba` start zero-filled (`vec![0u8; ...]`).
- However, if the client later sends a **non-incremental** `FramebufferUpdateRequest(incremental = 0)` (`req[0] == 0` in `server.rs` L731)—for example, after a resolution resize ([`session.rs`](../../../src-tauri/src/session.rs) L185), when recovering from a dropped frame, or if `prev_client_rgba` is reallocated on resize (`server.rs` L919)—the client is requesting a **keyframe (non-XOR delta)**!
- If `encode_oyna_xor_rect` sends `flags = 0x01` (`is_xor_delta = true`) when `send_full` is `true`, the client XORs the delta against its existing `canvas_rgba` instead of replacing it, permanently corrupting the screen with XOR garbage!
- Both `ZstdDeltaTileDecoder` and [`RfbDecoder::decode_oyna_xor_rect`](../../../crates/rfb-protocol/src/decoder.rs) (lines 200, 250–252) **already support** `is_xor_delta == false` (`flags & 0x01 == 0`), where the decompressed tile is copied directly into `canvas_rgba`!

### 2.2 Missing `"Disconnect"` Button & Unwired `disconnect_mac` Command in `ui/src/App.tsx`
- In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (line 80), `#[tauri::command] async fn disconnect_mac(mac_id: String, ...)` is registered and tears down the active session cleanly.
- However, in [`ui/src/App.tsx`](../../../ui/src/App.tsx) (lines 551–558), when `peer.connected === true`, the peer card only renders a `"Reconnect"` button (which re-opens `ConnectModal`) and there is **no way to disconnect** an active session from the sidebar, header, or `CommandPalette`!

### 2.3 Missing Host-to-Guest Clipboard (`ServerCutText`, `msg_type 3`)
- Task 13 wired Guest-to-Host clipboard (`ClientCutText`, `msg_type 6` -> `GuestEvent::Clipboard` -> `arboard::Clipboard::set_text`).
- However, copying text on the **Host PC** never sends `ServerCutText (msg_type 3)` to connected guests, nor is there a `send_host_clipboard` command or automatic host clipboard watcher in [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs).

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Add `is_keyframe: bool` Support to `encode_oyna_xor_rect` (`crates/rfb-protocol/src/server.rs`)

1. In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs), update `encode_oyna_xor_rect` (around line 344) to accept `is_keyframe: bool`:
   ```rust
   #[allow(clippy::too_many_arguments)]
   pub fn encode_oyna_xor_rect(
       x: u16,
       y: u16,
       w: u16,
       h: u16,
       full_rgba: &[u8],
       prev_client_rgba: &mut [u8],
       fb_width: u16,
       use_lz4: bool,
       zstd_level: i32,
       is_keyframe: bool,
   ) -> Vec<u8>
   ```
2. Inside `encode_oyna_xor_rect`, when extracting each row (`row` in `0..rh`):
   - Always update `prev_client_rgba`: `prev_slice.copy_from_slice(curr_slice);`
   - If `is_keyframe` is `true`, copy `curr_slice` directly into `raw_payload` (no XOR) and set `is_all_zero = false`.
   - If `is_keyframe` is `false`, compute the XOR delta between `curr_slice` and `prev_slice` into `raw_payload` as before.
3. Set `flags` based on `is_keyframe`:
   ```rust
   let xor_flag = if is_keyframe { 0x00u8 } else { 0x01u8 };
   let flags: u8 = xor_flag | (if use_lz4 { 0x02 } else { 0x00 });
   ```
4. In `write_task` ([`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) around line 996), pass `send_full` as `is_keyframe` to `encode_oyna_xor_rect`:
   ```rust
   encode_oyna_xor_rect(
       rect.x,
       rect.y,
       rect.width,
       rect.height,
       &frame.full_rgba,
       &mut prev_client_rgba,
       frame.width,
       use_lz4,
       zstd_level,
       send_full,
   )
   ```
5. Update existing unit tests in `crates/rfb-protocol/src/server.rs` that call `encode_oyna_xor_rect` to pass `false` (or test both `true` and `false`), and add a new regression test `test_oyna_xor_zstd_keyframe_recovery_after_corrupted_canvas` verifying that even if `decoder.canvas_rgba` contains arbitrary stale pixels, decoding an `encode_oyna_xor_rect(..., is_keyframe = true)` rect restores exact pixel equality with the server frame!

### Step 3.2: Wire Host-to-Guest Clipboard (`ServerCutText`, `msg_type 3`) in `server.rs` & `host.rs`

1. In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs):
   - Add a builder function for RFB `ServerCutText (msg_type 3)`:
     ```rust
     /// Builds a standard RFB 3.8 `ServerCutText` (msg_type 3) packet:
     /// `[3u8, 0, 0, 0, len: u32 BE, text_bytes...]`
     pub fn build_server_cut_text(text: &str) -> Vec<u8> {
         let bytes = text.as_bytes();
         let mut out = Vec::with_capacity(8 + bytes.len());
         out.extend_from_slice(&[3u8, 0, 0, 0]);
         out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
         out.extend_from_slice(bytes);
         out
     }
     ```
   - In `RfbServer`, add a broadcast channel for host-to-guest clipboard text (`clipboard_tx: broadcast::Sender<String>`), along with a public method:
     ```rust
     pub fn broadcast_clipboard(&self, text: String) {
         let _ = self.clipboard_tx.send(text);
     }
     ```
   - Subscribe each connected guest (`let mut clipboard_rx = self.clipboard_tx.subscribe();`) and pass `clipboard_rx` into `write_task`.
   - Inside `write_task`'s `tokio::select!` loop, add a branch:
     ```rust
     Ok(text) = clipboard_rx.recv() => {
         let pkt = build_server_cut_text(&text);
         if write_half.write_all(&pkt).await.is_err() {
             break;
         }
         if write_half.flush().await.is_err() {
             break;
         }
     }
     ```
2. In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs):
   - Store a reference or clone of the server's `clipboard_tx` (or expose `server.broadcast_clipboard(text)` via `HostRuntime`).
   - Add a `pub async fn send_host_clipboard(&self, text: String) -> Result<(), String>` method on `HostManager`.
   - Also in `HostManager::start_hosting`, poll the local OS clipboard (`arboard::Clipboard`) every `500ms` (remembering `last_clipboard_text: String`, updated both when local clipboard changes and when `GuestEvent::Clipboard` sets it so it doesn't echo back) and automatically call `rfb_server.broadcast_clipboard(new_text)` when the host copies new text!

### Step 3.3: Wire `"Disconnect"` Button & Error Notification Banner in `ui/src/App.tsx` and `CommandPalette.tsx`

1. In [`ui/src/App.tsx`](../../../ui/src/App.tsx):
   - Add a `disconnectPeer(peerId: string)` handler:
     ```tsx
     const disconnectPeer = useCallback(async (peerId: string) => {
       try {
         await invoke("disconnect_mac", { macId: peerId });
       } catch (err) {
         console.warn("disconnect_mac error:", err);
       }
       setPeers((prev) =>
         prev.map((p) => (p.id === peerId ? { ...p, connected: false } : p))
       );
     }, []);
     ```
   - Add a dismissible `connectionError: string | null` state in `App.tsx`. In `handleConnectModalSubmit`, if `invoke("connect_mac", ...)` throws an error, set `setConnectionError(String(err))` so the user gets immediate visual feedback if an IP/port/password fails (in addition to `ConnectModal`'s inline error).
   - In the Sidebar peer card ([`ui/src/App.tsx`](../../../ui/src/App.tsx) lines 550–566):
     - When `peer.connected` is `true`, render both `"Reconnect"` and a red-tinted `"Disconnect"` button (`onClick={(e) => { e.stopPropagation(); void disconnectPeer(peer.id); }}`).
     - When `peer.connected` is `false`, render `"Connect"`.
2. In [`ui/src/components/CommandPalette.tsx`](../../../ui/src/components/CommandPalette.tsx):
   - Accept `onDisconnectActivePeer?: () => void` in `Props` and add an `"Actions"` command `"Disconnect Active Remote Session"` when `activePeerId` is connected.

---

## 4. Verification Criteria
1. Run `cargo test --workspace` and verify the new `test_oyna_xor_zstd_keyframe_recovery_after_corrupted_canvas` and `test_server_cut_text_roundtrip` unit tests pass.
2. Run `cargo clippy --workspace --all-targets -- -D warnings` with 0 warnings.
3. Run `npm run typecheck`, `npm run lint`, and `npm run build` in `ui/` with 0 errors and 0 warnings.
