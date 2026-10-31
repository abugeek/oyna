# Task 10: Post-Execution Bug Fixes — Persistence Wiring, ContinuousUpdates Handshake & OS Hook Forwarding

## 1. Objective
Fix the client-side regressions and incomplete wirings introduced during the first execution pass across [`ui/src/App.tsx`](../../../ui/src/App.tsx), [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs), [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs), and [`src-tauri/src/win_keyboard_hook.rs`](../../../src-tauri/src/win_keyboard_hook.rs).

---

## 2. Specific Bugs & Missing Wirings Found in Audit

### 2.1 `list_saved_peers` Is Never Called on App Startup (`ui/src/App.tsx`)
- **Issue**: `src-tauri/src/main.rs` (L269) implements `list_saved_peers` and `App.tsx` (L259) calls `upsert_saved_peer` when connecting, **but `App.tsx` never loads `list_saved_peers` on mount**! Restarting the app always shows an empty device list even though `<app_config_dir>/peers.json` has saved peers.
- **Fix**:
  - Add a startup `useEffect` in [`ui/src/App.tsx`](../../../ui/src/App.tsx) that calls `invoke<SavedPeerProfile[]>("list_saved_peers")`, maps each `SavedPeerProfile` to a `PeerDevice` (with `connected: false`), sets `peers`, and selects `peers[0].id` as `activePeerId`.

### 2.2 `Ctrl + \`` (Device Cycle Shortcut) Was Accidentally Deleted (`ui/src/App.tsx` L122–147)
- **Issue**: The sidebar (`L364`) instructs the user `"Press Ctrl + ` to cycle active device"`, and `MacViewport.tsx` (`L534`) ignores `e.ctrlKey && e.code === "Backquote"` so `App.tsx` can handle it—**but the `Backquote` handler was accidentally deleted from `App.tsx` when `handleGlobalKeyDown` was written!**
- **Fix**:
  - In `handleGlobalKeyDown` ([`ui/src/App.tsx`](../../../ui/src/App.tsx) L123), add:
    ```tsx
    if (e.ctrlKey && e.code === "Backquote") {
      e.preventDefault();
      if (activePeerId) {
        invoke("release_all_keys", { macId: activePeerId }).catch(() => {});
      }
      setActivePeerId((prev) => {
        if (peers.length === 0) return null;
        const idx = peers.findIndex((p) => p.id === prev);
        const next = peers[(idx + 1) % peers.length];
        return next ? next.id : prev;
      });
      return;
    }
    ```

### 2.3 Premature `ContinuousUpdates` Freezes Standard VNC Servers After Frame 1 (`crates/rfb-protocol/src/lib.rs` L226 & `src-tauri/src/session.rs` L110)
- **Issue**:
  1. In [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (L226–228), `connect_split` unconditionally sends Client Message Type `150` (`enable_continuous_updates(true, ...)`) during initial handshake before the server has sent `ServerEvent::ContinuousUpdatesEnded (150)`. Standard VNC servers (including TightVNC, x11vnc, and Oyna's own `server.rs`) do not recognize client message `150` until negotiated, causing stream desynchronization or immediate disconnect.
  2. Worse, in [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L110 & L183), `continuous_enabled` is initialized to `true`, which **completely disables the `16ms` `request_framebuffer_update(true)` polling loop (`if !continuous_enabled`)**! As a result, any server that does not push continuous updates stops sending frames after Frame #1!
- **Fix**:
  1. Remove `writer.enable_continuous_updates(true, 0, 0, width, height).await?;` from `connect_split` in [`crates/rfb-protocol/src/lib.rs`](../../../crates/rfb-protocol/src/lib.rs) (L226–228).
  2. In [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs) (L110), initialize `let mut continuous_enabled = false;` so standard incremental polling (`request_framebuffer_update(true)` every `16ms`) works immediately on all RFB servers, and only set `continuous_enabled = true` when `SessionCommand::EnableContinuousUpdates` is triggered by receiving `ServerEvent::ContinuousUpdatesEnded (150)` from a server that genuinely supports it!

### 2.4 `win_keyboard_hook.rs` Swallows `Alt+Tab` & `Win` Without Forwarding to the Active Remote Session (`src-tauri/src/win_keyboard_hook.rs` L47–56)
- **Issue**: When `VIEWPORT_CAPTURE_ACTIVE` is `true`, `low_level_keyboard_proc` returns `1` for `Alt+Tab` (`vk == 0x09 && alt_down`) and `Win` (`vk == 0x5B || vk == 0x5C`), blocking Windows from handling them—**but never forwards those keys to the remote session!**
- **Fix**:
  - Pass an `mpsc::UnboundedSender<HookKeyEvent>` (or `OnceLock<AppHandle>`) into `init_keyboard_hook(app_handle)` in [`src-tauri/src/win_keyboard_hook.rs`](../../../src-tauri/src/win_keyboard_hook.rs).
  - When `low_level_keyboard_proc` intercepts:
    - `Alt + Tab` (on keydown `WM_KEYDOWN` / `WM_SYSKEYDOWN`) → emit gesture `AppSwitcherNext` (`⌘+Tab` on macOS, `Alt+Tab` on Windows/Linux).
    - `Win + Space` (`vk == 0x20` while `Win` is held) → emit gesture `Spotlight` (`⌘+Space` on macOS, `Win+S` on Windows).
    - Standalone `VK_LWIN` (`0x5B`) / `VK_RWIN` (`0x5C`) keydown/keyup → forward as `MetaLeft` / `MetaRight` (`down: true/false`) to `send_windows_key` for the active session!

### 2.5 Wrong Gesture Names on Windows/Linux Toolbar Buttons (`ui/src/App.tsx` L559–562 & `FloatingHud.tsx` L173–185)
- **Issue**: When `activePeer.osKind !== "macos"`, `App.tsx` (L559–561) calls `triggerGesture("MissionControl")`, `triggerGesture("ShowDesktop")`, and `triggerGesture("LockScreen")` (which send macOS `⌃↑`, `F11`, and `⌘⌃Q`), even though `MacSystemGesture` in `crates/mac-input-bridge/src/lib.rs` (L26–30) already defines `WinTaskView`, `WinSearch`, `WinShowDesktop`, `WinLock`, and `CtrlAltDel`!
- **Fix**:
  - Update the non-macOS toolbar buttons in [`ui/src/App.tsx`](../../../ui/src/App.tsx) (L558–563), [`ui/src/components/FloatingHud.tsx`](../../../ui/src/components/FloatingHud.tsx) (L171–187), and [`ui/src/components/CommandPalette.tsx`](../../../ui/src/components/CommandPalette.tsx) (L100–113) to invoke `WinTaskView`, `WinSearch`, `WinShowDesktop`, `WinLock`, and `CtrlAltDel`.

### 2.6 Native OS Fullscreen Window Call (`ui/src/App.tsx` L129 & L567)
- **Issue**: Pressing `F11` or clicking the Fullscreen button only sets React state `isFullscreen`, hiding the sidebar and header, but leaves the OS window titlebar and borders visible.
- **Fix**:
  - Create a helper `toggleFullscreen()` in `App.tsx` that calls `getCurrentWindow().setFullscreen(next)` from `@tauri-apps/api/window` alongside `setIsFullscreen(next)`.

---

## 3. Verification & Acceptance Criteria
- [ ] Saved peers in `<app_config_dir>/peers.json` load automatically when Oyna starts.
- [ ] Pressing `Ctrl + \`` cycles between peers and calls `release_all_keys` on the previous peer.
- [ ] Connecting to both standard VNC servers and macOS Screen Sharing streams continuous frames past Frame 1 without freezing.
- [ ] Pressing `Alt+Tab` or `Win+Space` inside the focused Windows viewport triggers the corresponding remote action instead of being silently swallowed.
- [ ] Pressing `F11` toggles native borderless OS fullscreen via `@tauri-apps/api/window`.

---

## 4. Follow-up Fix: Single-Outstanding-Request Flow Control (Latency & Artifact Fix)

### 4.1 Root Cause of Windows → macOS Screen Sharing Lag & Dirty Pixels
- **Issue**: The `16ms` polling loop introduced in §2.3 (`writer.request_framebuffer_update(true)` fired blindly every tick in [`src-tauri/src/session.rs`](../../../src-tauri/src/session.rs)) grew a request backlog on Apple's Screen Sharing server: because the writer never waited for the previous update to be consumed, the server queued up requests faster than the network could drain them. The visible result was steadily increasing input-to-pixel latency, torn/dirty-pixel artifacts (partially decoded updates interleaved with newer ones), and a session that degraded the longer it ran.
- **Fix**:
  1. **Removed polling entirely** — no `16ms` ticker, no `EnableContinuousUpdates` negotiation, no `UpdateDimensions` command.
  2. **Added `FrameBarrier` flow control**: the reader task sends a `FrameBarrier { width, height, full_refresh }` over an unbounded channel **only after a `FramebufferUpdate` has been fully decoded and forwarded to the UI**; the writer task then issues exactly one new `FramebufferUpdateRequest` (incremental, unless a full refresh is pending). At most one update is ever outstanding, and a 3-second watchdog re-issues the in-flight request if no update arrives, so the pipeline can always recover instead of freezing.
  3. **`SessionCommand::RefreshFull`** lets a UI viewport that mounts after the initial full frame request a fresh full repaint; because *more than one outstanding request can never be represented* (Apple's server coalesces queued requests into a single update), a refresh is always folded into the next barrier instead of being sent alongside an in-flight request.
  4. **`Resized` handling**: a server-side resolution change (or a stale-canvas mismatch detected at stream attach) sets `pending_full_refresh`, so the next request is non-incremental (`request_framebuffer_update(false)`).
  5. **Oyna-only gating**: custom wire controls (`SetQualityMode`, Ping, file chunks) and the `-320` OynaXorZstd encoding advertisement are sent only to hosts that identify as Oyna; standard RFB peers (Apple Screen Sharing, TightVNC, …) receive only spec-compliant messages.
  6. **Strict decoder hardening** in [`crates/rfb-protocol/src/decoder.rs`](../../../crates/rfb-protocol/src/decoder.rs): truncated ZRLE tiles, trailing bytes, short/trailing zlib streams, out-of-bounds rects, and wrong-length Zlib payloads now surface as errors (or are clipped) instead of being zero-filled, which eliminates the persistent dirty-pixel residue after decoder desync.
  7. **UI frame handling**: [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) drives GPU texture/canvas size from the binary frame header, coalesces renders per `requestAnimationFrame`, and throttles pointer/cursor IPC — no WebGPU device re-initialization on resize.

### 4.2 Verification
- `cargo test --workspace --exclude oyna-tauri`: 67 passed / 0 failed (incl. new decoder regression tests: truncated tiles, trailing bytes, row-padded palettes, shared Apple-style zlib stream, wrong Zlib length, resize preservation, out-of-bounds raw clipping, output cap).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.
- `npm run typecheck` / `npm run lint` in `ui/`: clean.
- Manual acceptance (Windows viewer → Mac mini Screen Sharing): sustained input latency does not grow; no dirty-pixel residue; window resize re-paints fully; pointer stays responsive.
- Live end-to-end acceptance (Windows 11 viewer → Mac mini Screen Sharing, real session, 2026-10-19):
  1. **Cold start → connect**: the viewport attaches the binary frame channel ~10 ms after `Peer connected successfully` with **no remount** (`Attached binary frame stream channel` in the log), and the attach's `RefreshFull` is folded into the next barrier (`Deferring full refresh until the next frame barrier`), keeping the request count at one.
  2. **Sustained streaming**: 209 → 596 frames in 12 s (~32 fps) with `rtt ≈ 1.5 ms`, then uninterrupted for the rest of the session (4 892+ frames of live content; ~1–2 fps average while the remote screen is static, which is expected as Apple's server only sends updates on change).
  3. **Input round-trips through the real UI** (CDP-dispatched trusted events into the same React handlers a physical mouse/keyboard hits): wheel scrolled the remote session list; a click opened the remote Chrome app menu; `Escape` sent via the keyboard path closed it; pointer moves reach the Mac.
  4. **Reconnect while live** (peer card → *Reconnect* → modal prefill → *Connect*): backend logs `Cleanly disconnecting previous session before replacing on reconnect`, the old reader's teardown is suppressed (`Suppressing peer-disconnected event for locally initiated disconnect`), and the UI stays `LIVE` with no toast or `Disconnected` flip.
  5. **Keyring persistence** (Windows): `cmdkey /list` shows `LegacyGeneric:target=peer-Abdullahs-Mac-mini-local:5900.dev.oyna.app`, and the connect modal prefills the saved password on every open, including after a full app restart.

### 4.3 Additional Bugs Found During Live Windows → macOS Testing

1. **WebGPU shader failed to compile — the video surface could never render (`ui/src/shaders/retina_lanczos.wgsl`).**
   - **Symptom**: the whole render pipeline was silently invalidated. Console flooded with `[Invalid RenderPipeline] ... due to a previous error` / `Invalid CommandBuffer ... Queue.Submit()` warnings on every animation frame; the remote frame was never drawn. WebView2 window captures appear blank/white, which is how this hid as a "blank screen".
   - **Root cause**: WGSL `textureSample` (implicit LOD) must only be called from uniform control flow; Tint rejected the shader at line 78 (`sample_lanczos3` fallback path) → shader module invalid → pipeline invalid.
   - **Fix**: switch all implicit-LOD `textureSample` calls to `textureSampleLevel(..., 0.0)` (equivalent for this mip-less fullscreen post-process pass). Verified live: pipeline warning flood gone, frames render.
2. **Reconnect race flipped UI back to "Disconnected" (`src-tauri/src/session.rs`).**
   - **Symptom**: connecting while a session to the same peer already existed correctly replaced it in the backend, but the *old* session's reader task still emitted `peer-disconnected` for the same peer id, so the UI immediately showed "Disconnected" + an error toast while the new session was actually streaming. The viewport then stopped re-attaching and showed a stale frame.
   - **Fix**: an `Arc<AtomicBool> local_disconnect` flag is set by the writer task when it processes `SessionCommand::Disconnect`; the reader task suppresses the `peer-disconnected` emission for locally-initiated teardown (replacement on reconnect, explicit disconnect, shutdown). The reader's terminal socket error is likewise logged at `debug` for local disconnects so an intentional teardown does not look like a failure in the logs.
3. **Saved passwords never persisted (`src-tauri/Cargo.toml`).**
   - **Symptom**: `hasSavedPassword: true` in `peers.json`, but the connect modal never prefilled the password and Windows Credential Manager contained no entry; every fresh app run required retyping the password.
   - **Root cause**: `keyring = "3"` was declared with no store feature and keyring 3.x has no default store — it builds the in-memory **mock** store, where `save_*` "succeeds" but entries vanish on process exit.
   - **Fix**: enable platform stores: `windows-native` (Windows), `apple-native` (macOS), `sync-secret-service` + `crypto-rust` (Linux).
4. **`hasSavedPassword` was written from the "remember" checkbox alone (`ui/src/App.tsx`).**
   - **Symptom**: even with an empty password field and nothing saved, `peers.json` recorded `hasSavedPassword: true`, so the app claimed credentials existed that it never had.
   - **Fix**: the flag (and the `upsert_saved_peer` password argument) now require `rememberPassword && password.length > 0`.
5. **The viewport never attached the frame stream on the first connect (`ui/src/components/MacViewport.tsx`).**
   - **Symptom**: after opening the app (which mounts the viewer with the saved peer while still disconnected) and connecting, the canvas stayed black forever and the status bar showed `0 FPS`, even though the backend session was healthy and streaming (`get_streaming_metrics` reported `fps: 20`). Remounting the viewport (layout switch / HMR) "fixed" it, which is how it previously escaped testing.
   - **Root cause**: the `stream_frames` attach effect's dependency array was `[macId, handleBinaryFrame, rendererReady]` — `connected` was missing. On startup `rendererReady` flips to `true` while disconnected (the attach silently no-ops against a non-existent session); when the user then connects, none of the deps change, so the effect never re-ran and the Tauri `Channel` was never bound to the new session.
   - **Fix**: added `connected` to the deps and gated the attach on `connected && rendererReady`. Attaching late is safe by design: `stream_frames` always requests a full refresh, so no frame can be lost to the connect/renderer race.
6. **Frozen stream after any extra in-flight request — Apple's server coalesces queued requests (`src-tauri/src/session.rs`).**
   - **Symptom**: the live stream froze completely (`fps: 0`, identical screenshots while the Mac clock kept advancing). Each subsequent viewport attach produced exactly **one** frame (frame counter `+1`) and then froze again.
   - **Root cause**: `RefreshFull` could still push the writer to two outstanding `FramebufferUpdateRequest`s (`outstanding_requests >= 2` guard). Apple's Screen Sharing server coalesces multiple queued requests into a **single** `FramebufferUpdate`, so only one `FrameBarrier` came back for two counted requests — the outstanding count leaked at `1`, the writer never issued another request, and the stream stalled silently. Remounting the viewport masked it briefly (one more request → one more frame).
   - **Fix**: strict single-outstanding accounting — `RefreshFull` now *always* defers when any request is in flight (`outstanding_requests >= 1` → `pending_full_refresh`, applied to the next barrier), so a request is never counted without a distinct server reply. A 3-second watchdog ticker additionally re-issues the in-flight request when no update arrives, so a coalesced/lost reply self-heals instead of freezing. Both verified live: sustained streaming with `fps > 0` and monotonically increasing frame counters; input round-trips via the UI.
