# Task 17: Live Remote Multi-Monitor Switching, End-to-End Audio Broadcast, and `MulticastReceiver` Client Integration

## 1. Objective
Deliver seamless **Remote Multi-Monitor Switching** from the Viewer toolbar (allowing a connected guest to see all monitors on the remote Oyna Host and switch between Display 1, Display 2, etc. without reconnecting), complete the **Server-Side Audio Broadcast (`msg_type 253`) & Gapless WebAudio Playback** pipeline, and wire `MulticastReceiver` on the client side when `LanBroadcast` mode is enabled.

---

## 2. Root-Cause Audit (From Tasks 13–15 Execution Review)

### 2.1 Viewer Cannot Switch Remote Host Monitors During an Active Session
- [`crates/screen-capture/src/lib.rs`](../../../crates/screen-capture/src/lib.rs) can enumerate all physical monitors (`enumerate_displays()`) and capture any specific `display_id` (`FallbackCapturer::new(display_id)`).
- However, only the local Host user can pick a monitor before clicking `"Start Hosting"`. A connected remote user viewing the host has no way to see how many monitors the remote PC has or switch between Display 1 and Display 2 from the Viewer toolbar!

### 2.2 Server-Side `AudioPacket (msg_type 253)` Transmitter Not Wired & Overlapping WebAudio Playback
- Task 15 added `AudioPacket` (`msg_type 253`) framing in [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (lines 118–178), client decoding in [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs) (lines 483–508), and `peer-audio-packet` playback in [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (lines 104–149).
- However:
  1. [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) never sends `msg_type 253` packets to connected guests.
  2. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (line 138), `source.start()` is called with no timestamp argument (`source.start(0)`), which starts every packet immediately at `ctx.currentTime` instead of scheduling sequential 20ms packets at `Math.max(ctx.currentTime, nextStartTimeRef.current)`.

### 2.3 Client-Side `MulticastReceiver` Not Wired for `LanBroadcast` Mode
- In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs) (lines 367–418), selecting `LanBroadcast` spawns a UDP `MulticastBroadcaster` on `239.255.77.88:5991`.
- However, [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) never joins `239.255.77.88:5991` via `MulticastReceiver` when `QualityMode::LanBroadcast` is selected.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Add Remote Multi-Monitor Discovery & Live Display Switching (`OynaWireControl`)

1. In [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs), add a lightweight `WireDisplayInfo` struct and two new variants to `OynaWireControl` (around line 55):
   ```rust
   #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
   pub struct WireDisplayInfo {
       pub id: u32,
       pub name: String,
       pub width: u32,
       pub height: u32,
       pub is_primary: bool,
   }
   ```
   And inside `pub enum OynaWireControl`:
   ```rust
   /// Sent by Host -> Client on handshake (and after display switch) so the viewer knows available monitors.
   DisplayList {
       active_display_id: u32,
       displays: Vec<WireDisplayInfo>,
   },
   /// Sent by Client -> Host when the user selects a different monitor from the Viewer toolbar.
   SwitchDisplay {
       display_id: u32,
   },
   ```
2. In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs):
   - Add `GuestEvent::SwitchDisplay { client_id: String, display_id: u32 }` to `pub enum GuestEvent`.
   - In `read_task` (`msg_type == 252`), match `OynaWireControl::SwitchDisplay { display_id }`:
     - Verify `!is_view_only.load(Ordering::Relaxed)` (only interactive guests can switch the host display, or allow if permitted).
     - Emit `GuestEvent::SwitchDisplay { client_id, display_id }`.
   - Add a `control_tx: broadcast::Sender<OynaWireControl>` channel on `RfbServer` and a `pub fn broadcast_control(&self, msg: OynaWireControl)` helper (plus initial `DisplayList` state stored in `Arc<RwLock<Option<OynaWireControl>>>`) so:
     - Whenever a guest negotiates `Encoding::OynaStreamCaps (-319)`, `write_task` immediately sends the current `OynaWireControl::DisplayList` packet.
     - Whenever the active display changes, `broadcast_control` sends the updated `OynaWireControl::DisplayList` to all OynaStream guests.
   - Furthermore, in `write_task` ([`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) line 918), when `frame.width != last_w || frame.height != last_h` (e.g. switching from a 1080p primary monitor to a 4K secondary monitor):
     - If the client negotiated `Encoding::DesktopSize (-223)`, send a `FramebufferUpdate` with a `DesktopSize (-223)` pseudo-rectangle (`[0, 0, frame.width, frame.height, -223]`) before sending the full frame rects so the client resizes its canvas automatically!
3. In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs):
   - Use an `Arc<AtomicU32>` (`active_display_id`) shared with the capture task.
   - In the capture task loop, if `active_display_id.load(Ordering::Relaxed)` differs from the current `FallbackCapturer`'s `display_id`, recreate `FallbackCapturer::new(new_id)` on the fly and broadcast the updated `OynaWireControl::DisplayList`!
   - When `GuestEvent::SwitchDisplay { display_id, .. }` arrives, validate that `display_id` exists in `enumerate_displays()`, store it in `active_display_id`, and update `config.display_id`.
4. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) and [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs):
   - When `DecodedUpdate::WireControl(OynaWireControl::DisplayList { active_display_id, displays })` arrives in `session.rs`, emit a Tauri event `"peer-displays-updated"` with `{ peerId, activeDisplayId, displays }`.
   - Add `SessionCommand::SwitchDisplay(u32)` in `session.rs` which sends `OynaWireControl::SwitchDisplay { display_id }` over the socket.
   - Register `#[tauri::command] async fn switch_remote_display(mac_id: String, display_id: u32, ...)` in `src-tauri/src/main.rs`.
5. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx):
   - Listen for `"peer-displays-updated"` for `peer.id`.
   - When the remote host reports 1 or more displays in `peerDisplays`, render a compact monitor selector dropdown in the Viewer `<header>` (e.g. `🖥️ Display 1 (1920×1080)`) allowing one-click remote monitor switching via `invoke("switch_remote_display", { macId: peer.id, displayId })`!

### Step 3.2: Wire Server-Side `AudioPacket (msg_type 253)` Broadcast & Gapless WebAudio Playback

1. In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs):
   - Add `audio_tx: broadcast::Sender<crate::AudioPacket>` to `RfbServer` and expose `pub fn broadcast_audio(&self, pkt: crate::AudioPacket)` and `pub fn audio_sender(&self) -> broadcast::Sender<crate::AudioPacket>`.
   - In `write_task`, subscribe `let mut audio_rx = audio_tx.subscribe();` and add a `tokio::select!` branch that only sends `pkt.to_wire_bytes()` if `oyna_wire_supported` is `true`:
     ```rust
     Ok(audio_pkt) = audio_rx.recv(), if oyna_wire_supported => {
         let bytes = audio_pkt.to_wire_bytes();
         if write_half.write_all(&bytes).await.is_err() {
             break;
         }
         if write_half.flush().await.is_err() {
             break;
         }
     }
     ```
2. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (lines 104–149):
   - Add `const nextAudioTimeRef = useRef<number>(0);`.
   - When scheduling each `AudioBufferSourceNode`:
     ```ts
     const now = ctx.currentTime;
     const startAt = Math.max(now + 0.01, nextAudioTimeRef.current);
     source.start(startAt);
     nextAudioTimeRef.current = startAt + audioBuffer.duration;
     ```
     This guarantees smooth, gapless sequential playback without overlapping buffers!

### Step 3.3: Wire Client-Side `MulticastReceiver` When `LanBroadcast` Mode Is Active (`src-tauri/src/session.rs`)

1. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs):
   - When `SessionCommand::SetQualityMode(mode)` sets `LanBroadcast`, spawn a background task using `oyna_stream::multicast::MulticastReceiver::join(5991)` (guarded by an `AtomicBool` so at most one receiver task runs per session).
   - When a complete multicast payload is reassembled by `MulticastReceiver::recv_payload`, parse the `[width: u16, height: u16, rect_count: u16, ...]` dirty-tile batch, decompress each tile with a `ZstdDeltaTileDecoder`, and push the binary IPC frame directly to `frame_channel.send(Response::new(ipc_buf))`, updating `stream_engine.record_frame_stats(...)`.

---

## 4. Verification Criteria
1. Add an E2E test `test_e2e_remote_display_switching_and_desktop_size_resize` in `crates/e2e-tests/src/lib.rs` verifying `OynaWireControl::DisplayList`, `OynaWireControl::SwitchDisplay`, and `DesktopSize (-223)` dynamic canvas resizing.
2. Add a unit/integration test `test_server_audio_packet_broadcast_roundtrip` in `crates/rfb-protocol/src/server.rs` verifying `RfbServer::broadcast_audio` delivers `DecodedUpdate::Audio` to an OynaStream client.
3. Run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `npm run typecheck && npm run lint && npm run build` in `ui/` with 0 warnings or errors.
