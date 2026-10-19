# Task 20: Fix WebGPU Stationary Canvas Snapshot Blank Readback, Prevent Zombie Session on Peer Removal, and Wire Adaptive QoS Feedback Loop

## 1. Objective
Fix three subtle runtime defects discovered during the Phase 6 audit:
1. Calling `canvas.toDataURL("image/png")` in [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) when WebGPU (`isWebGpu === true`) is active and the remote desktop is stationary produces a blank/black PNG because WebGPU's swapchain texture is cleared after presentation unless `renderWebGpu` is invoked synchronously before readback.
2. Removing a connected peer (`×` button in [`ui/src/App.tsx`](../../../ui/src/App.tsx) `handleRemovePeer`) deletes the saved profile without calling `disconnect_mac`, leaking the active background `MacSessionHandle` TCP socket and Tokio tasks.
3. [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) updates `engine.metrics.rtt_ms` on `ServerEvent::Pong`, but never invokes `engine.handle_qos_feedback(&ControlMessage::QoSFeedback { ... })` to drive `StreamEngine`'s adaptive quality controller.

---

## 2. Root-Cause Audit (From Tasks 16–18 Execution Review)

### 2.1 WebGPU Swapchain Readback Produces Blank PNG on Snapshot (`ui/src/components/MacViewport.tsx`)
- In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (lines 461–495), `renderWebGpu` draws the persistent `gpu.texture` into the transient swapchain view returned by `gpu.context.getCurrentTexture().createView()`.
- Per the WebGPU specification, the swapchain texture is presented to the compositor at the end of the animation frame callback, and a subsequent `getCurrentTexture()` / `canvas.toDataURL("image/png")` in a later click handler reads an empty/unrendered swapchain texture unless a render pass is submitted in the **same** synchronous JavaScript turn right before `canvas.toDataURL("image/png")`.

### 2.2 Zombie Background Session on Peer Removal (`ui/src/App.tsx` & `src-tauri/src/main.rs`)
- In [`ui/src/App.tsx`](../../../ui/src/App.tsx) (lines 427–437), `handleRemovePeer(peerId)` calls `invoke("remove_saved_peer", { peerId })` and filters `peerId` out of `peers`, but **never calls `invoke("disconnect_mac", { macId: peerId })`** (nor does `remove_saved_peer` in [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) L433 disconnect an active session with that ID).
- If the user clicks `×` on a `LIVE` peer card, the UI card disappears while the background TCP socket, 16ms poll loop, and 2s Ping loop continue running indefinitely!

### 2.3 `ServerEvent::Pong` Does Not Feed `StreamEngine::handle_qos_feedback` (`src-tauri/src/session.rs`)
- In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (lines 400–412), when `ServerEvent::Pong { timestamp_us }` arrives, `session.rs` computes `rtt_ms` and sets `engine.metrics.rtt_ms = rtt_ms;`, bypassing `engine.handle_qos_feedback(&ControlMessage::QoSFeedback { ... })`.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Render WebGPU Swapchain Synchronously Before `toDataURL` (`ui/src/components/MacViewport.tsx`)

1. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (`handleTakeSnapshot`, lines 720–735):
   - Right before `const dataUrl = canvas.toDataURL("image/png");`, check if `gpuResourcesRef.current` is active and synchronously invoke `renderWebGpu`:
     ```ts
     const handleTakeSnapshot = useCallback(() => {
       const canvas = canvasRef.current;
       if (!canvas) return;
       try {
         if (gpuResourcesRef.current) {
           renderWebGpu(gpuResourcesRef.current, filterModeRef.current);
         }
         const dataUrl = canvas.toDataURL("image/png");
         ...
     ```
   - Also in `startRecording` (line 748), trigger an initial `if (gpuResourcesRef.current) { renderWebGpu(gpuResourcesRef.current, filterModeRef.current); }` right after `recorder.start(1000)` so the recording stream immediately captures the current stationary frame even before the next dirty rect arrives.

### Step 3.2: Tear Down Active Session When Removing a Peer (`src-tauri/src/main.rs` & `ui/src/App.tsx`)

1. In [`src-tauri/src/main.rs`](../../../src-tauri/src/main.rs) (`remove_saved_peer`, line 433):
   - Inject `state: tauri::State<'_, AppState>` into `remove_saved_peer`.
   - Before removing the peer from disk storage, check `state.sessions.lock().await.remove(&peer_id)` and send `SessionCommand::Disconnect` if a session was active:
     ```rust
     #[tauri::command]
     async fn remove_saved_peer(
         state: tauri::State<'_, AppState>,
         peer_id: String,
     ) -> Result<(), String> {
         if let Some(handle) = state.sessions.lock().await.remove(&peer_id) {
             let _ = handle.cmd_tx.send(SessionCommand::Disconnect).await;
         }
         let mut peers = storage::load_saved_peers();
         peers.retain(|p| p.id != peer_id);
         storage::save_saved_peers(&peers)?;
         let _ = storage::delete_keyring_password(&peer_id);
         tracing::info!(%peer_id, "Removed saved peer profile and closed any active session");
         Ok(())
     }
     ```

### Step 3.3: Feed Live RTT into `StreamEngine::handle_qos_feedback` (`src-tauri/src/session.rs`)

1. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (lines 400–412), when `ServerEvent::Pong { timestamp_us }` is received:
   ```rust
   ServerEvent::Pong { timestamp_us } => {
       let now_us = u64::try_from(
           std::time::SystemTime::now()
               .duration_since(std::time::UNIX_EPOCH)
               .unwrap_or_default()
               .as_micros(),
       )
       .unwrap_or(0);
       #[allow(clippy::cast_precision_loss)]
       let rtt_ms = (now_us.saturating_sub(timestamp_us)) as f64 / 1000.0;
       let mut engine = engine_reader.lock().await;
       let fps = engine.metrics.current_fps;
       let decode_time_ms = engine.metrics.avg_decode_ms;
       engine.handle_qos_feedback(&orchardpane_orchard_stream::ControlMessage::QoSFeedback {
           rtt_ms,
           packet_loss_pct: 0.0,
           decode_time_ms,
           fps,
       });
   }
   ```

---

## 4. Verification Criteria
1. Run `cargo test --workspace` and verify all unit and E2E tests pass.
2. Run `cargo clippy --workspace --all-targets -- -D warnings` with 0 warnings.
3. Run `npm run typecheck`, `npm run lint`, and `npm run build` in `ui/` with 0 errors and 0 warnings.
