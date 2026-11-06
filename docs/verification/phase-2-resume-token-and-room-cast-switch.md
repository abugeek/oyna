# Phase 2: Fast Resume Token & Second Caster Room Switching Verification

## Summary
Implements both:
1. **Fast Resume Token Wire & Client Integration (Phase 2 D8 / SC2)**:
   - Host issues a single-use 32-byte resumption token (`TYPE_RESUME_TOKEN` = 36) to authenticated viewers upon handshake.
   - Viewer stores and caches the token with a 60-second validity window.
   - On reconnect / drop recovery, the client transmits `oyna_protocol::resume_packet` (`TYPE_RESUME` = 37) instead of a full `hello`, achieving sub-300ms session recovery without re-negotiating video formats or display parameters.
   - If a fast resume token is rejected or expires, the client automatically falls back to a full handshake.
   - Exposed `tokenResumed?: boolean;` in IPC `OynaStreamInfo` and `StreamInfo`.
2. **Second Caster Handshake & Room Switching (Phase 2 D4)**:
   - When a room mode device (e.g. meeting room TV or classroom panel) is already actively receiving a cast from Caster A and a second device (Caster B) initiates a connection, unilateral takeover is prohibited.
   - Instead, the host sends a non-fatal notice to the active caster (`"Device B wants to cast"` via `TYPE_NOTICE`) and prompts the room prompter (`HostPrompter::confirm_cast_switch`).
   - If confirmed by the room panel / prompter, the host disconnects Caster A with `"Cast switched to Device B"` (`shared.finish(&CloseReason::HostClosed)`), releases the slot, and admits Caster B.
   - If declined by the prompter, Caster B is rejected with `InUse` (`ACK_STATUS_IN_USE` with Caster A's name), while Caster A remains actively casting without interruption.

---

## Key Changes

### Option 1: Fast Resume Token (Phase 2 D8 / SC2)
1. **Protocol & Handshake (`crates/protocol/src/resume.rs`)**:
   - `resume_token_packet`: encodes 32-byte token from host (`PacketType::ResumeToken` = 36).
   - `decode_resume_token`: decodes single-use token from packet payload.
   - `resume_packet`: encodes `ResumeRequest` (`PacketType::Resume` = 37) carrying token, flags, and optional UDP port/session fields.
2. **Host Token Store & Verification (`crates/host/src/session.rs`, `admission.rs`, `resume.rs`)**:
   - `ResumeTokenStore`: maintains cryptographic association between single-use 32-byte tokens and `peer_key`.
   - Host verifies and consumes token on arrival, restoring session state immediately and delivering a fresh IDR keyframe without re-running encoder configuration.
3. **Core Viewer Resumption (`crates/viewer/src/session.rs`, `connect.rs`, `tcp_reader.rs`)**:
   - `SessionHandle::take_resume_token()`: retrieves the latest resumption token received from the host.
   - `ConnectRequest`: carries `resume_token: Option<[u8; 32]>`. When set, transmits `resume_packet` on the TLS transport.
4. **Desktop Tauri Stream Client (`src-tauri/src/stream_client.rs`)**:
   - `RESUME_TOKEN_CACHE`: process-wide `OnceLock<StdMutex<ResumeTokenMap>>` caching tokens per endpoint address (60s lifetime).
   - `spawn_tcp_reader`: on `TYPE_RESUME_TOKEN`, decodes and caches the token against `address`.
   - `connect_oyna_stream`: takes cached resume token for `address` when not performing a takeover.
   - `run_handshake`: if `request.resume_token` is present, writes `oyna_protocol::resume_packet` and populates `info.token_resumed = Some(true)`.
   - `open_with_fallback`: if fast resume fails or is rejected, clears `attempt.resume_token = None` and seamlessly falls back to full handshake.
5. **IPC Schema & Types (`ui/src/types/ipc.ts`)**:
   - Added `tokenResumed?: boolean;` to `OynaStreamInfo`. Verified with `npm run check:ipc`.

### Option 2: Second Caster Handshake & Room Switching (Phase 2 D4)
1. **Host Prompter Extension (`crates/host/src/prompter.rs`)**:
   - Added `fn confirm_cast_switch(&self, requester_name: &str, current_name: &str) -> PromptFuture<'_, bool>` to `HostPrompter` (defaulting to `false`).
2. **Session Coordinator Notices & Room Takeover (`crates/host/src/takeover.rs`)**:
   - Extended `SessionCoordinator.state` with `mpsc::Sender<String>` for non-fatal stream notices.
   - `coord.notify_active(message)`: posts live notices to the active caster without terminating the stream.
   - `coord.try_takeover_room(requester_name)`: validates room mode switch, notifies active caster with `"Cast switched to {requester_name}"`, and signals session cancellation.
3. **Admission Control (`crates/host/src/admission.rs`)**:
   - On connection arrival when slots are occupied:
     - Detects `is_room_session` (`current.is_room || info.is_room`).
     - Notifies active caster: `coord.notify_active("{info.peer_name} wants to cast")`.
     - Awaits `backends.prompter.confirm_cast_switch(&info.peer_name, &current.peer_name)`.
     - On confirmation (`true`): initiates `coord.try_takeover_room`, acquires freed `ViewerSlot` (`_acquired_slot`), and admits Caster B with `initial_hello`.
     - On decline (`false`): sends `oyna_protocol::hello_ack_in_use(&current.peer_name)` to Caster B, while Caster A remains connected.
4. **Viewer TCP Reader (`crates/viewer/src/tcp_reader.rs`)**:
   - Updated notice handling to recognize `"Cast switched to "` in addition to `"Taken over by "`.
   - Calls `shared.finish(&CloseReason::HostClosed)` to gracefully finalize session without attempting auto-resume.

---

## Automated Verification Suite

### Integration Tests (`crates/viewer/tests/device_tls.rs`)
1. **`session_fast_resume_with_token_restores_session`**:
   - Establishes authenticated device TLS connection with host.
   - Verifies host issues 32-byte `ResumeToken`.
   - Closes first session and reconnects using `request.resume_token = Some(token)`.
   - Confirms resumed connection succeeds immediately and receives video keyframe.
2. **`room_cast_second_caster_handshake_and_switch`**:
   - Configures host with `max_viewers = 1`, room mode mutual trust, and custom `SwitchPrompter`.
   - Caster A connects in room mode and receives video stream.
   - Caster B connects while `prompter.allow = false`:
     - Caster B is rejected with `Rejection::InUse { holder: "Alice Laptop" }`.
     - Caster A receives notice `"Bob Laptop wants to cast"`.
     - Caster A remains connected and streaming.
   - Caster B connects while `prompter.allow = true`:
     - Caster B connection is accepted and streams video.
     - Caster A receives notice `"Cast switched to Bob Laptop"` and disconnects cleanly with `CloseReason::HostClosed`.

### Test Results
```bash
cargo test --test device_tls
# 6 passed; 0 failed; 0 ignored; finished in 0.54s
```

### Full Verification Checklist
- **Check formatting**: `cargo fmt --all -- --check`: **PASS**
- **Lint**: `cargo clippy --workspace --all-targets -- -D warnings`: **PASS**
- **Test**: `cargo test --workspace --exclude oyna-tauri`: **PASS**
- **IPC consistency**: `npm run check:ipc`: **PASS** (49 commands checked, 50 defined in Rust)
- **Frontend Typecheck**: `npm --prefix ui run typecheck`: **PASS**
- **Frontend Lint**: `npm --prefix ui run lint`: **PASS**
- **Frontend Build**: `npm --prefix ui run build`: **PASS**
