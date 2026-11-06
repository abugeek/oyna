# Phase 2 D5: Pause Control on Desktop & Viewer UI Verification

## Summary
Implements full Pause / Resume control across the Desktop & Viewer UI (Phase 2 D5 / Track A).
When a session is paused, the viewer sends `CONTROL_PAUSE` (command 24) to the host. The host sets `paused = true`, stops transmitting video frames, and keeps a warm keyframe ready. When unpaused, `force_keyframe` is asserted on the host and video streaming resumes immediately.

## Key Changes
1. **Core Viewer Session (`crates/viewer/src/session.rs`)**:
   - Added `paused: AtomicBool` to `SessionShared` (initialized to `false`).
   - Implemented `SessionHandle::set_paused(&self, paused: bool)`: stores the atomic boolean with `Release` order and sends `CONTROL_PAUSE` packet with value `paused as u32`.
   - Implemented `SessionHandle::is_paused(&self) -> bool` with `Acquire` order.

2. **Desktop Tauri IPC (`src-tauri/`)**:
   - Added `const CONTROL_PAUSE: u8 = 24;` in `stream_client.rs`.
   - Added `paused: Arc<AtomicBool>` tracking in `Connection` struct.
   - Added IPC commands `set_oyna_paused(state, paused, stream_id)` and `is_oyna_paused(state, stream_id)`.
   - Registered both commands in `tauri::generate_handler![...]` in `main.rs`.

3. **IPC Typing (`ui/src/types/ipc.ts`)**:
   - Added `SetOynaPausedArgs` interface (`paused: boolean; streamId?: string;`).
   - Added `set_oyna_paused` and `is_oyna_paused` to `IpcCommands`.
   - Verified with `npm run check:ipc`.

4. **Localization (`ui/src/design/i18n.ts`)**:
   - Added localized strings for `hud.pause` and `hud.resume`.
   - Added localized strings for `commands.pauseStream` and `commands.resumeStream`.
   - Added localized strings for `session.pauseHost`, `session.resumeHost`, and `session.streamPaused` across English (`en`), Russian (`ru`), Uzbek (`uz`), and Spanish (`es`).

5. **UI Components (`ui/src/components/`)**:
   - **`StreamView.tsx`**: Single-stream viewer dialog adds Pause / Resume button next to Disconnect, along with a floating overlay banner ("Stream Paused") with a Resume button over the frozen canvas.
   - **`FloatingHud.tsx`**: Fullscreen floating HUD adds a Pause / Resume pill button.
   - **`StreamTile.tsx`**: Multi-stream tile view adds a Pause / Resume button in the header toolbar and a centered "Stream Paused" badge over the canvas.
   - **`UnifiedStreamPlayer.tsx`**: Multi-layout session player adds a Pause / Resume button in the control bar and an interactive Resume overlay on the canvas.
   - **`CommandPalette.tsx`**: Quick Command Palette (Ctrl+K) adds a "Pause Video Stream (⏸)" / "Resume Video Stream (▶)" action.
   - **`App.tsx`**: Wires `streamPausedMap` state and `toggleActivePeerPause` handler to `FloatingHud` and `CommandPalette`.

6. **Automated Integration Tests (`crates/viewer/tests/session.rs`)**:
   - Added `pause_and_resume_stream_toggles_video_transmission`: starts a real host, connects a viewer, pauses the stream, asserts zero frames transmitted during pause, unpauses the stream, and asserts that video resumes immediately with a fresh keyframe.
