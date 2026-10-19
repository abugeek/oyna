# Task 18: Clean Remote Cursor Overlay (`CursorPos -232`) and One-Click Session Snapshot & WebM Video Recording

## 1. Objective
Eliminate the double-cursor & dirty-tile bloat caused by baking a software cursor triangle into `WindowsGdiCapturer`'s RGBA framebuffer by wiring the existing RFB `CursorPos (-232)` stream to a smart SVG Remote Cursor Overlay in `MacViewport.tsx`, and add one-click **Lossless PNG Snapshot (`📷`)** and **60FPS WebM Session Recording (`⏺ Record`)** to the Viewer toolbar, Floating HUD, and Command Palette.

---

## 2. Root-Cause Audit (From Tasks 13–15 Execution Review)

### 2.1 Baked-In Software Cursor in `WindowsGdiCapturer` Causes Double Cursors & Extra Dirty Tiles
- In [`crates/screen-capture/src/windows_capture.rs`](../../../crates/screen-capture/src/windows_capture.rs) (lines 231–269), Task 15 drew a 12×18 white/black cursor triangle directly into the captured `rgba` framebuffer before computing 64×64 dirty tiles.
- This causes two issues:
  1. **Double Cursor During Interactive Control**: When a guest controls the host, their local mouse cursor is already at `(x, y)`, and 16ms later the baked-in white triangle appears underneath their cursor, creating a lagging shadow/double cursor.
  2. **Unnecessary Bandwidth on Stationary Desktops**: Every 1-pixel mouse move dirties up to four 64×64 RGBA tiles (`16 KB` raw per move) even when the desktop pixels haven't changed at all—whereas [`crates/rfb-protocol/src/server.rs`](../../../crates/rfb-protocol/src/server.rs) (lines 937–956) **already** sends `CapturedFrame.cursor_pos` as a 12-byte `Encoding::CursorPos (-232)` pseudo-rect!
- Meanwhile, in [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (line 206), `DecodedUpdate::CursorMoved { x: _x, y: _y } => {}` currently drops those `CursorPos (-232)` updates on the floor!

### 2.2 Missing Session Snapshot & Screen Recording Tools
- Pro remote-desktop and screen-sharing users frequently need to capture a quick lossless screenshot of a remote machine or record a troubleshooting/demo session without installing external screen recorders.

---

## 3. Step-by-Step Implementation Plan

### Step 3.1: Replace Baked RGBA Cursor with Clean `CursorPos (-232)` Overlay (`windows_capture.rs`, `session.rs`, `MacViewport.tsx`)

1. In [`crates/screen-capture/src/windows_capture.rs`](../../../crates/screen-capture/src/windows_capture.rs) (lines 222–269):
   - Keep `GetCursorInfo` so `cursor_pos: Option<(i32, i32)>` continues to be populated accurately on every `CapturedFrame`.
   - Remove the pixel-baking loop (`for dy in 0..18i32 ...`) so `rgba` contains pure desktop pixels and moving the mouse on a static desktop sends **zero** pixel tiles—only a 12-byte `Encoding::CursorPos (-232)` header!
2. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (around line 206):
   - Add a `[derive(Clone, Serialize)] #[serde(rename_all = "camelCase")] pub struct CursorMovedPayload { pub peer_id: String, pub x: u16, pub y: u16 }`.
   - Handle `DecodedUpdate::CursorMoved { x, y }` by emitting `"peer-cursor-moved"` with `CursorMovedPayload { peer_id: mac_id.clone(), x, y }`.
3. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx):
   - Track `remoteCursor: { x: number; y: number } | null` and `lastLocalMouseMoveRef = useRef<number>(0)`.
   - Listen to `"peer-cursor-moved"` for `peer.id` and update `remoteCursor`.
   - In `handlePointerEvent`, record `lastLocalMouseMoveRef.current = performance.now()`.
   - Render a clean, pointer-events-none SVG cursor overlay over the canvas when `remoteCursor` is present AND either:
     - `viewOnly` is `true` (so view-only spectators always see the presenter's cursor smoothly), OR
     - `performance.now() - lastLocalMouseMoveRef.current > 1500` (so if the remote host user moves the mouse while the guest's mouse is idle, the guest sees the host's cursor).

### Step 3.2: Add Lossless PNG Snapshot (`📷`) & 60FPS WebM Video Recording (`⏺ Record`) (`MacViewport.tsx`, `CommandPalette.tsx`)

1. In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx):
   - **Snapshot (`takeSnapshot`)**:
     ```ts
     const takeSnapshot = useCallback(() => {
       const canvas = canvasRef.current;
       if (!canvas) return;
       const dataUrl = canvas.toDataURL("image/png");
       const a = document.createElement("a");
       const safeName = peer.name.replace(/[^a-zA-Z0-9_-]/g, "_").toLowerCase();
       a.href = dataUrl;
       a.download = `orchardpane-${safeName}-${Date.now()}.png`;
       a.click();
     }, [peer.name]);
     ```
   - **Session Video Recording (`toggleRecording`)**:
     - Track `isRecording: boolean`, `recordingSeconds: number`, `mediaRecorderRef = useRef<MediaRecorder | null>(null)`, and `recordedChunksRef = useRef<Blob[]>([])`.
     - When starting recording:
       - Capture stream from `canvasRef.current.captureStream(60)`.
       - Pick supported MIME type (`MediaRecorder.isTypeSupported("video/webm;codecs=vp9") ? "video/webm;codecs=vp9" : "video/webm"`).
       - Instantiate `MediaRecorder`, push non-empty `ondataavailable` blobs to `recordedChunksRef.current`, and on `onstop`, create a `Blob`, trigger download as `orchardpane-${safeName}-${Date.now()}.webm`, and reset state.
   - Add `"📷 Snapshot"` and `"⏺ Record"` (or pulsing red `"⏹ 00:XX"` when recording) buttons in both the `<header>` toolbar and the Fullscreen Floating HUD.
2. In [`ui/src/components/CommandPalette.tsx`](../../../ui/src/components/CommandPalette.tsx):
   - Add `"Action: Take Remote Screen Snapshot (PNG)"` (`Ctrl+Shift+S` or custom action event) so users can trigger a snapshot directly from the `Ctrl+K` palette.

---

## 4. Verification Criteria
1. Run `cargo test --workspace` and verify all workspace tests pass.
2. Run `cargo clippy --workspace --all-targets -- -D warnings` with 0 warnings.
3. Run `npm run typecheck`, `npm run lint`, and `npm run build` in `ui/` with 0 errors and 0 warnings.
