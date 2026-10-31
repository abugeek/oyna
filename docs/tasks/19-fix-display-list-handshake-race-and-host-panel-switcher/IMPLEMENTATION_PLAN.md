# Task 19: Fix `DisplayList` Handshake Race Condition, Enforce View-Only Guard on `SwitchDisplay`, and Wire Live Monitor Switcher in `HostControlPanel.tsx`

## 1. Objective
Fix a critical timing race condition in [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) where `OynaWireControl::DisplayList` is broadcast before the connecting guest finishes its RFB handshake and `SetEncodings` negotiation (causing the initial monitor list to be silently dropped), enforce the `view_only` permission check on `OynaWireControl::SwitchDisplay`, update `HostStatus` when the active monitor changes, and add a live monitor switcher dropdown inside `HostControlPanel.tsx` while hosting is active.

---

## 2. Root-Cause Audit (From Tasks 16–18 Execution Review)

### 2.1 Race Condition Drops Initial `OynaWireControl::DisplayList` on Guest Connect (`crates/rfb-protocol/src/server.rs` & `src-tauri/src/host.rs`)
- In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) (lines 535–595), immediately upon `listener.accept()`, `start_rfb_server` spawns `handle_client_session` and **immediately** emits `GuestEvent::ClientConnected` (line 591)—**before** `handle_client_session` has completed the RFB 3.8 banner, authentication, `ServerInit`, or read the client's `SetEncodings (msg_type 2)` (lines 756–782).
- When [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs) (lines 289–314) receives `GuestEvent::ClientConnected`, it immediately calls `server_handle_events.broadcast_control(OynaWireControl::DisplayList { ... })` (line 310).
- In `server.rs` (lines 991–1004), when `write_task` pulls that `DisplayList` from `control_rx.recv()`, it checks:
  ```rust
  if oyna_stream_writer.load(Ordering::Relaxed) { ... }
  ```
- Because `read_task` has not yet processed `SetEncodings (msg_type 2)` (line 776) at that instant, `oyna_stream_writer` is still `false`, and **`write_task` silently drops the `DisplayList` packet!**
- Consequently, a real connected Oyna Viewer never receives the initial `DisplayList` on connect unless another guest joins later or the display is switched manually.

### 2.2 Missing `view_only` Permission Check on `OynaWireControl::SwitchDisplay` (`crates/rfb-protocol/src/server.rs`)
- In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) (lines 935–942), `OynaWireControl::SwitchDisplay { display_id }` forwards `GuestEvent::SwitchDisplay` without checking `is_view_only`, allowing a View-Only spectator to switch the host's active display.

### 2.3 Stale `HostStatus` Display Metadata & Static Monitor Label in `HostControlPanel.tsx` (`src-tauri/src/host.rs` & `ui/src/components/HostControlPanel.tsx`)
- In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs) (lines 52, 82–96), `ActiveHostSession.display` is a static `DisplayInfo` captured at `start_hosting` time. When `GuestEvent::SwitchDisplay` (lines 381–410) or `HostManager::switch_display` (lines 658–686) switches the monitor, `session.display` is never updated, so `get_host_status` continues returning the old monitor's name and resolution.
- In [`ui/src/components/HostControlPanel.tsx`](../../../ui/src/components/HostControlPanel.tsx) (lines 188–193), while hosting is active, the `"Display"` field is static text rather than an interactive `<select>` bound to `switch_host_display`, and `HostControlPanel.tsx` does not listen to `"host-display-switched"`.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Cache `latest_control` in `HostServerHandle` & Send `DisplayList` Immediately Upon `SetEncodings` (`crates/rfb-protocol/src/server.rs`)

1. In [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs):
   - Add `pub latest_display_list: Arc<std::sync::RwLock<Option<OynaWireControl>>>` to `HostServerHandle` (initialized to `Arc::new(std::sync::RwLock::new(None))`).
   - In `HostServerHandle::broadcast_control(&self, msg: OynaWireControl)`:
     ```rust
     pub fn broadcast_control(&self, msg: OynaWireControl) {
         if matches!(msg, OynaWireControl::DisplayList { .. }) {
             if let Ok(mut guard) = self.latest_display_list.write() {
                 *guard = Some(msg.clone());
             }
         }
         let _ = self.control_tx.send(msg);
     }
     ```
   - Pass `Arc::clone(&latest_display_list)` into `handle_client_session`.
   - Inside `handle_client_session`, create an `oyna_caps_notify = Arc::new(Notify::new())` shared between `read_task` and `write_task`.
   - In `read_task` (`msg_type == 2`, lines 776–778), when `enc == -320 || enc == -319`:
     ```rust
     if !oyna_stream_reader.swap(true, Ordering::SeqCst) {
         oyna_caps_notify_reader.notify_one();
     }
     ```
   - In `write_task`'s `tokio::select!` loop, add a branch:
     ```rust
     () = oyna_caps_notify_writer.notified() => {
         let cached = latest_display_list.read().ok().and_then(|g| g.clone());
         if let Some(ctrl) = cached {
             if let Ok(json_bytes) = serde_json::to_vec(&ctrl) {
                 let mut ctrl_msg = Vec::with_capacity(5 + json_bytes.len());
                 ctrl_msg.push(252u8);
                 ctrl_msg.extend_from_slice(&(json_bytes.len() as u32).to_be_bytes());
                 ctrl_msg.extend_from_slice(&json_bytes);
                 if writer.write_all(&ctrl_msg).await.is_err() || writer.flush().await.is_err() {
                     break;
                 }
             }
         }
     }
     ```
   - Also in `read_task` (`msg_type == 252`, lines 935–942), check `is_view_only` before forwarding `OynaWireControl::SwitchDisplay`:
     ```rust
     OynaWireControl::SwitchDisplay { display_id } => {
         let is_view_only = guests_perm
             .lock()
             .await
             .get(&gid_str)
             .is_some_and(|g| g.view_only);
         if !is_view_only {
             let _ = ev_tx
                 .send(GuestEvent::SwitchDisplay {
                     guest_id: gid_str.clone(),
                     display_id,
                 })
                 .await;
         }
     }
     ```

### Step 3.2: Update `ActiveHostSession.display` Dynamically & Wire Live Monitor Switcher in `HostControlPanel.tsx`

1. In [`src-tauri/src/host.rs`](../../../src-tauri/src/host.rs):
   - Change `display: DisplayInfo` in `ActiveHostSession` (line 52) to `display: Arc<std::sync::RwLock<DisplayInfo>>`.
   - In `HostManager::get_status` (lines 88–95), read `session.display.read()` so `display_name`, `display_width`, and `display_height` always reflect the currently active display.
   - In `GuestEvent::SwitchDisplay` (lines 381–410) and `HostManager::switch_display` (lines 658–686), update `*session_display.write().unwrap() = target.clone();`.
2. In [`ui/src/components/HostControlPanel.tsx`](../../../ui/src/components/HostControlPanel.tsx):
   - Listen to `"host-display-switched"` alongside `"host-guest-connected"` and `"host-guest-disconnected"` to call `void refreshStatus()`.
   - In the `"Screen Sharing Active"` card (lines 188–193), when `displays.length > 1`, render a `<select>` dropdown allowing the Host user to switch the shared monitor live via `invoke("switch_host_display", { displayId: Number(e.target.value) })` followed by `void refreshStatus()`.

---

## 4. Verification Criteria
1. Add a regression test in `crates/e2e-tests/src/lib.rs` where `broadcast_control(OynaWireControl::DisplayList { .. })` is called **before** any client connects, and verify that a newly connecting client that sends `SetEncodings` with `-320` immediately receives `OynaWireControl::DisplayList` without requiring a second `broadcast_control` call!
2. Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` with 0 warnings.
3. Run `npm run typecheck`, `npm run lint`, and `npm run build` in `ui/` with 0 errors and 0 warnings.
