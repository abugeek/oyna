# Phase 2 D9 / SC3: Session Takeover & "Move Here" Integration Verification

## Summary
Implements session takeover and "Move Here" / "Take Back" integration across the entire stack (Phase 2 D9 / Plan 18 SC3).
When a trusted device connects while an active session exists on the host, the host responds with `ACK_STATUS_IN_USE` (status 4) along with the active holder's device name. The viewer UI informs the user (e.g. `${host} is in use by ${holder}`) and offers **"Move Here"**. On confirmation, the viewer reconnects with hello flag `0x10` (`HELLO_FLAG_TAKEOVER`). The host notifies the displaced viewer with a `TYPE_NOTICE` `"Taken over by {requester_name}"` and disconnects it cleanly. The displaced viewer retains the dimmed last frame on canvas, displays the notice, and provides a **"Take back"** button allowing the displaced device to reclaim the stream seamlessly.

## Key Changes
1. **Host Coordinator & Admission (`crates/host/src/takeover.rs` & `admission.rs`)**:
   - `SessionCoordinator`: manages active session registration, atomic session IDs (`next_id: AtomicU64`), and takeover cancellation channels (`oneshot::Sender<String>`).
   - `ActiveSessionRegistration`: unregisters only if the stored registration ID matches, preventing displaced sessions on exit from clearing registrations created by new active sessions.
   - `admit_and_serve_with_continuity`:
     - Checks if incoming session has control, is not in room mode, and meets owner permissions (`is_owner || !current.is_owner`).
     - When `takeover` flag is set, triggers `coord.try_takeover(&info.peer_name, info.is_owner)`, waits for the slot to be freed, acquires a `ViewerSlot`, and retains `_acquired_slot` for the full session duration.
     - When `takeover` flag is absent, replies with `oyna_protocol::hello_ack_in_use(&current.peer_name)`.

2. **Core Viewer Session & TCP Reader (`crates/viewer/src/tcp_reader.rs`)**:
   - When receiving `TYPE_NOTICE` beginning with `"Taken over by "`:
     - Calls `sink.on_notice(text)`.
     - Calls `shared.finish(&CloseReason::HostClosed)`: stops the auto-resumer from trying to reconnect in a loop and triggers `sink.on_closed(&CloseReason::HostClosed)` for the UI.

3. **Desktop Tauri IPC (`src-tauri/`)**:
   - Added `const HELLO_FLAG_TAKEOVER: u8 = oyna_protocol::HELLO_FLAG_TAKEOVER;` in `stream_client.rs`.
   - Updated `connect_oyna_stream` command to accept `takeover: Option<bool>`.
   - When `takeover` is true, asserts `flags |= HELLO_FLAG_TAKEOVER` in the hello packet and skips pre-connection cache reuse.
   - Updated hello ack parser: on `ACK_STATUS_IN_USE`, decodes `HelloAck` and returns `Err("the host is in use by {holder}")`.

4. **IPC Typing (`ui/src/types/ipc.ts`)**:
   - Added `takeover?: boolean | null;` argument to `IpcCommands.connect_oyna_stream`.
   - Verified via `npm run check:ipc`.

5. **Error Explanation & Internationalization (`ui/src/lib/connectError.ts` & `ui/src/design/i18n.ts`)**:
   - Added `inUseHolder?: string;` property to `FriendlyConnectError`.
   - `explainConnectError`: extracts the holder name when error string includes `"in use by"`, providing user-friendly title and guidance.
   - Added `moveHere`, `takeBack`, and `takenOverNotice` translations across `en`, `ru`, `uz`, and `es`.

6. **Viewer UI Components (`ui/src/components/`)**:
   - **`UnifiedStreamPlayer.tsx`**:
     - Listens for `NOTICE_MESSAGE_KIND` (kind 4) in `frameChannel.onmessage` and stores `hostNotice`.
     - Listens for `oyna-stream-closed` IPC event.
     - Displays "Move Here" button when error contains `inUseHolder`.
     - When session is taken over, dims the canvas, displays the yellow notice banner, and offers "Take Back" button to reclaim the stream.
   - **`StreamView.tsx`**:
     - Updated `connect(transportOverride, takeover)` to pass `takeover` flag.
     - Displays "Move Here" button on in-use error and "Take Back" button on takeover.
   - **`StreamTile.tsx`**:
     - Listens for `NOTICE_MESSAGE_KIND` in the tile data channel.
     - Handles `oyna-stream-closed` and displays "Move Here" and "Take Back" buttons in error state.

7. **Automated Integration Tests (`crates/viewer/tests/device_tls.rs`)**:
   - Added `session_takeover_and_take_back_reclaims_stream`:
     - Pairs Device A and Device B with a real host.
     - Device A connects first (`takeover: false`) and streams video.
     - Device B attempts connection (`takeover: false`) and is rejected with `Rejection::InUse { holder: "Device A" }`.
     - Device B reconnects with `takeover: true` ("Move Here"): takeover succeeds, Device B receives video, Device A receives "Taken over by Device B" notice and closes cleanly.
     - Device A reconnects with `takeover: true` ("Take Back"): take back succeeds, Device A reclaims video, Device B receives "Taken over by Device A" notice and closes cleanly.

## Verification Checklist
- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets -- -D warnings`: PASS
- `cargo test --workspace --exclude oyna-tauri`: PASS
- `npm run check:ipc`: PASS (49 checked, 50 defined in Rust)
- `npm --prefix ui run typecheck`: PASS (0 errors)
- `npm --prefix ui run lint`: PASS (0 warnings, 0 errors)
- `npm --prefix ui run build`: PASS (Vite production build succeeded)
