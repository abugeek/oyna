# Task 13: Fix Host Late-Joiner Blank Screen, Default View-Only, OS-Aware Keymap, Scroll Stampede & Host Clipboard/Cursor

## 1. Executive Summary & Audit Findings

Following the execution of Tasks 10–12 (51/51 Rust tests passing, 0 Clippy warnings, 0 ESLint/TS warnings), a deep end-to-end audit of the runtime pathways revealed **6 critical functional bugs and protocol edge cases** that impact real-world Windows/macOS/Linux sessions:

1. **BUG-13A — Late-Joiner Blank Screen on Stationary Host (`crates/rfb-protocol/src/server.rs` & `src-tauri/src/host.rs`)**:
   - When `start_hosting` starts, `WindowsGdiCapturer` captures Frame #1 (`prev_rgba` is empty, so all 64×64 tiles are marked dirty) and broadcasts it over `frame_tx` before any guest has connected.
   - When a guest connects seconds or minutes later, `capturer.capture_frame()` only emits `dirty_rects` for tiles that changed since the previous 33ms tick. If the host desktop is stationary, `dirty_rects` is empty (`[]`), and `write_task` in `server.rs` (`L753`) executes `if frame.dirty_rects.is_empty() { continue; }`.
   - Furthermore, when the client sends `FramebufferUpdateRequest` (`msg_type == 3`) with `incremental == 0` (`req[0] == 0`), `server.rs` (`L630–636`) reads and discards the 9-byte request without scheduling a full-frame update.
   - **Impact**: Any guest connecting after the first 33ms of hosting sees a **100% black/blank screen** (or partial screen tiles) until every pixel on the host monitor happens to change.

2. **BUG-13B — `default_view_only` Ignored & Broken `connected_at_secs` in `server.rs` (`crates/rfb-protocol/src/server.rs` L449–457)**:
   - In `HostControlPanel.tsx`, checking `"Screen Share Only (Block remote mouse & keyboard by default)"` sends `default_view_only: true` in `StartHostRequest`.
   - However, `HostConfig` in `server.rs` does not have a `default_view_only` field, and `start_rfb_server` (`L455`) hardcodes `view_only: false` when inserting `GuestInfo` into `guests_arc`.
   - Consequently, `guests_map.lock().await.get(&guest_id).map_or(req.default_view_only, |g| g.view_only)` in `host.rs` (`L256–260`) always finds `Some(guest)` with `view_only == false`, allowing full remote mouse/keyboard injection even when `"Screen Share Only"` was enabled!
   - Also, `connected_at_secs: Instant::now().elapsed().as_secs()` (`L454`) always evaluates to `0`.

3. **BUG-13C — Pressing `Ctrl+C` on a Windows/Linux Peer Sends `Win+C` (`crates/mac-input-bridge/src/lib.rs` & `ui/src/App.tsx`)**:
   - `MacInputConfig::default()` sets `swap_ctrl_and_cmd: true`.
   - When connecting to a **Windows** or **Linux** host (including another OrchardPane Windows Host), `swap_ctrl_and_cmd` remains `true` unless the user manually clicks the toolbar toggle.
   - With `swap_ctrl_and_cmd: true`, pressing `ControlLeft` (`Ctrl+C`, `Ctrl+V`, `Ctrl+Z`) translates to `MAC_COMMAND_L` (`0xFFE7`), which `InputInjector` on Windows maps to `VK_LWIN` (Windows Key). Thus, pressing `Ctrl+C` on a remote Windows PC triggers `Win+C` instead of Copy!
   - Similarly, in `App.tsx` (`L154–168`), the `hook-key-event` listener triggers macOS `Spotlight` (`⌘+Space`) and `AppSwitcherNext` (`⌘+Tab`) even when `activePeer.osKind` is `"windows"` or `"linux"`.

4. **BUG-13D — Scroll Inertia Task Stampede (`src-tauri/src/main.rs` L198–259)**:
   - Every single `wheel` DOM event invokes `send_wheel_event`, which unconditionally calls `tokio::spawn` (`L233`) to run an `8ms` (120Hz) loop calling `bridge.step_inertia()`.
   - Because a trackpad or mouse wheel emits 30–100 `wheel` events per second, 30–100 concurrent Tokio tasks are spawned simultaneously, all locking `bridge` and calling `step_inertia()` every `8ms`. This drains the velocity 30× faster than intended instead of decaying at a single steady 120Hz rate.

5. **BUG-13E — Host Missing Bidirectional Clipboard & Remote Cursor Position (`crates/rfb-protocol/src/server.rs` & `src-tauri/src/host.rs`)**:
   - `server.rs` (`L696–709`) reads `ClientCutText (msg_type 6)` into `text_buf` and drops it without emitting a `GuestEvent::Clipboard` event.
   - `WindowsGdiCapturer::capture_frame()` captures `CursorInfo { x, y, visible }`, but `host.rs` (`L189–206`) discards `frame.cursor`, and `server.rs` never sends `CursorPos (-232)` pseudo-encoding updates to clients that advertise `Encoding::CursorPos (-232)`.

6. **BUG-13F — Multi-File & Large-File Drop UI Freeze (`ui/src/components/MacViewport.tsx` L167–194 & `src-tauri/src/main.rs` L275–347)**:
   - `handleDropFiles` in `MacViewport.tsx` only reads `files[0]` (ignoring additional dropped files) and converts the entire `ArrayBuffer` into a JavaScript `number[]` (`Array.from(new Uint8Array(buffer))`) in a single IPC call, while `transfer_file_to_peer` loops without yielding (`tokio::task::yield_now().await`).

---

## 2. Step-by-Step Implementation Plan

### Step 1: Fix Late-Joiner Blank Screen, `default_view_only`, Clipboard & CursorPos in `crates/rfb-protocol/src/server.rs`

1. **Update `HostConfig`, `ServerFrame`, and `GuestEvent` in `crates/rfb-protocol/src/server.rs`**:
   - Add `pub default_view_only: bool` to `HostConfig` (with `#[serde(default)]` so existing callers/tests or JSON deserialization remain flexible; update struct literals in `src-tauri/src/host.rs` and `crates/e2e-tests/src/lib.rs`).
   - Add `pub cursor_pos: Option<(u16, u16)>` to `ServerFrame` (or default `None` in tests).
   - Add `Clipboard { guest_id: String, text: String }` to `GuestEvent`.

2. **Fix `GuestInfo` initialization in `start_rfb_server` (`crates/rfb-protocol/src/server.rs` L449–457)**:
   - Set `view_only: cfg.default_view_only` (using `config_arc.default_view_only`).
   - Compute `connected_at_secs` using `std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()`.

3. **Fix Late-Joiner Blank Screen & `FramebufferUpdateRequest(incremental=0)` in `handle_client_session` (`crates/rfb-protocol/src/server.rs`)**:
   - Create `let force_full_frame = Arc::new(AtomicBool::new(true));` (initialized to `true` so the very first frame sent to any new guest is ALWAYS a full-screen update!).
   - Also track `supports_cursor_pos = Arc::new(AtomicBool::new(false));` when `SetEncodings` (`msg_type == 2`) includes `-232` (`Encoding::CursorPos`).
   - In `read_task` under `msg_type == 3` (`FramebufferUpdateRequest`):
     ```rust
     3 => {
         // FramebufferUpdateRequest (incremental: u8, x: u16, y: u16, w: u16, h: u16)
         let mut req = [0u8; 9];
         if reader.read_exact(&mut req).await.is_err() {
             break;
         }
         if req[0] == 0 {
             // Client requested a non-incremental (full) framebuffer update
             force_full_reader.store(true, Ordering::SeqCst);
         }
     }
     ```
   - In `read_task` under `msg_type == 6` (`ClientCutText`):
     - Check `!is_view_only` from `guests_perm`, convert `text_buf` via `String::from_utf8_lossy(&text_buf).to_string()`, and send `GuestEvent::Clipboard { guest_id: gid_str.clone(), text }` over `ev_tx`.
   - In `write_task` (`crates/rfb-protocol/src/server.rs` L749–825):
     - Check `let send_full = force_full_writer.swap(false, Ordering::SeqCst);`.
     - Construct the effective dirty rect list for this client:
       ```rust
       let full_rect = [ServerRect {
           x: 0,
           y: 0,
           width: frame.width,
           height: frame.height,
       }];
       let rects_to_send: &[ServerRect] = if send_full {
           &full_rect
       } else {
           &frame.dirty_rects
       };
       ```
     - Also check if `cursor_pos` changed (`last_cursor_pos != frame.cursor_pos`) and `supports_cursor_pos.load(Ordering::Relaxed)` is `true`.
     - If `rects_to_send.is_empty()` and there is no cursor position update to send, `continue;` (and if `send_full` was `true` when `frame.rgba` was empty, restore `force_full_writer.store(true, Ordering::SeqCst)`).
     - When sending `FramebufferUpdate`, include the count of `rects_to_send.len() + usize::from(send_cursor)` and if `send_cursor` is true, write the 12-byte `CursorPos` pseudo-rectangle header (`x = cx`, `y = cy`, `width = 0`, `height = 0`, `encoding = -232i32.to_be_bytes()`) with 0 payload bytes!

4. **Ensure Stationary Screen Still Delivers `ServerFrame` in `src-tauri/src/host.rs`**:
   - In `src-tauri/src/host.rs` (`L188–209`), `capturer.capture_frame()` already sends `ServerFrame` every 33ms on `frame_broadcast.send(server_frame)` even when `dirty_rects` is empty!
   - Populate `cursor_pos: frame.cursor.and_then(|c| if c.visible && c.x >= 0 && c.y >= 0 { Some((c.x as u16, c.y as u16)) } else { None })` in `ServerFrame`.
   - Handle `GuestEvent::Clipboard { guest_id, text }` in `event_task` (`src-tauri/src/host.rs` L229–337): emit `"host-clipboard-update"` with `{ guest_id, text }` to the Tauri frontend so the host can sync clipboard text.

---

### Step 2: Fix Scroll Inertia Task Stampede in `src-tauri/src/main.rs`

In [`src-tauri/src/main.rs`](file:///D:/projects/rust/orchardpane/src-tauri/src/main.rs):
1. Add `inertia_running: Arc< std::sync::atomic::AtomicBool >` to `AppState` (initialized to `Arc::new(std::sync::atomic::AtomicBool::new(false))`).
2. In `send_wheel_event` (`L198–259`):
   - Push the wheel impulse:
     ```rust
     {
         let mut bridge = state.input_bridge.lock().await;
         bridge.push_wheel_impulse(delta_x, delta_y);
     }
     ```
   - Only spawn the `8ms` decay loop if `state.inertia_running.compare_exchange(false, true, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst).is_ok()`!
   - Inside the spawned task, loop every `8ms`, step inertia, send `SessionCommand::WheelSteps`, and when `sx == 0 && sy == 0` (or `cmd_tx.send` errs), call `inertia_running.store(false, std::sync::atomic::Ordering::SeqCst)` before breaking!
   - Also yield (`tokio::task::yield_now().await`) inside the chunk loop of `transfer_file_to_peer` (`L297–344`) so progress events stream smoothly to the UI between 64KB chunks.

---

### Step 3: Fix OS-Aware Modifier Mapping (`Ctrl` vs `⌘`) & Hook Shortcuts in `ui/src/App.tsx` and `src-tauri/src/session.rs`

1. **Emit `CursorMoved` or handle remote cursor in `src-tauri/src/session.rs`**:
   - In `session.rs` (`L224–226`), `DecodedUpdate::CursorMoved { x, y }` is already logged cleanly.

2. **Auto-Configure `terminalPassthrough` (`swap_ctrl_and_cmd`) by Active Peer's OS in `ui/src/App.tsx`**:
   - When `activePeer?.osKind` changes (or when a peer connects and `detectOsKind` resolves its `osKind`):
     - If `activePeer.osKind === "macos"`, `swap_ctrl_and_cmd` should be `true` (`terminalPassthrough = false`).
     - If `activePeer.osKind === "windows"` or `activePeer.osKind === "linux"`, `swap_ctrl_and_cmd` should be `false` (`terminalPassthrough = true`) so `Ctrl+C`, `Ctrl+V`, `Ctrl+A`, `Ctrl+Z` send `CONTROL_L` (`0xFFE3`) instead of `MAC_COMMAND_L` (`0xFFE7`)!
   - Add a `useEffect` in `ui/src/App.tsx` watching `activePeer?.id` and `activePeer?.osKind`:
     ```ts
     useEffect(() => {
       if (!activePeer) return;
       const shouldPassthroughCtrl = activePeer.osKind === "windows" || activePeer.osKind === "linux";
       setTerminalPassthrough(shouldPassthroughCtrl);
       invoke("set_terminal_passthrough", { enabled: shouldPassthroughCtrl }).catch(() => {});
     }, [activePeer?.id, activePeer?.osKind]);
     ```
   - Also in `ui/src/App.tsx` (`L154–168`), inside the `"hook-key-event"` listener, make gesture routing OS-aware:
     ```ts
     if (payload.type === "gesture" && payload.gesture) {
       const peerOs = peersRef.current.find((p) => p.id === currentActive)?.osKind;
       let mappedGesture = payload.gesture;
       if (peerOs === "windows" || peerOs === "linux") {
         if (payload.gesture === "Spotlight") mappedGesture = "WinSearch";
         if (payload.gesture === "AppSwitcherNext") mappedGesture = "WinTaskView";
       }
       triggerGesture(mappedGesture);
     }
     ```
   - Also in `ui/src/App.tsx`, listen for `"host-clipboard-update"` (`{ guest_id: string; text: string }`) and write `event.payload.text` to `navigator.clipboard.writeText(...)` so clipboard sync works bidirectionally when hosting!

3. **Support Multi-File Drops in `ui/src/components/MacViewport.tsx` (`L167–194`)**:
   - Update `handleDropFiles` to iterate over all dropped files (`for (let i = 0; i < files.length; i++)`) sequentially rather than only transferring `files[0]`.

---

## 3. Verification & Test Suite Requirements

Add a new unit/integration test in `crates/rfb-protocol/src/server.rs` (or `crates/e2e-tests/src/lib.rs`):
- `test_late_joiner_receives_initial_full_frame_when_stationary`:
  - Starts the RFB server, connects a client, sends `FramebufferUpdateRequest(incremental=0)`, and broadcasts a `ServerFrame` with `dirty_rects: vec![]` (simulating a stationary host desktop).
  - Asserts that the server still sends a `FramebufferUpdate` containing the full-screen `ServerRect` (`width`, `height`) to the newly connected client!
- Run:
  1. `cargo test --workspace`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cd ui && npm run typecheck && npm run lint && npm run build`
