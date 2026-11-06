# Phase 2: Backend, Protocol & Native Platform Integration Verification

**Date:** 2026-11-06  
**Status:** Complete & Verified  
**Scope:** Non-UI/UX tracks of Phase 2 (*Effortless Connection and Classroom Casting* - [`docs/design/phase-2-effortless-connection.md`](../../docs/design/phase-2-effortless-connection.md)).

---

## 1. Scope & Accomplishments

While the UI/UX agent handled desktop/web interfaces, this track completed the underlying protocol, network transport, native FFI, and platform integration layers across Rust, Windows WinUI (C#), Android (Kotlin/NDK), and Apple UniFFI:

### D1 & Track A: Reverse Dial-Out Casting
- **Protocol & Core Engine:** Implemented bidirectional capability flags and reverse dial-out handshakes in `crates/protocol`, `crates/host`, and `crates/windows-host` (`cast_to_observer_with_shutdown`).
- **C ABI / FFI:** Added `oyna_host_cast_to` to `crates/oyna-win-ffi/include/oyna_win_ffi.h` and implemented it in `crates/oyna-win-ffi/src/host.rs`.
- **Apple UniFFI:** Added `HostEngine::cast_to(&self, target_address: String)` in `crates/host-ffi/src/lib.rs`.
- **Windows WinUI Integration:** Added `Native.oyna_host_cast_to` in `windows-app/Oyna.WinUI/Interop/Native.cs` and hooked it into `TrayIcon.cs` ("Cast to Room…") and `MainWindow.xaml.cs`.
- **Android Classroom Panel:** Implemented `RoomPanelActivity.kt` to accept reverse dial-out connections from laptops with honest-state presenter overlays.

### D5 & Track A: Touch, Pen, Pause & Host Mute
- **Touch & Stylus Injection:** Multi-touch (`TYPE_TOUCH`, message 34) and pen pressure/tilt/barrel (`TYPE_PEN`, message 35) wire formats in `crates/protocol/src/input.rs`. Implemented `InjectSyntheticPointerInput` on Windows in `crates/input-injector` and `crates/windows-host`.
- **Pause Control:** Implemented `TYPE_PAUSE` (message 37) wire frame. Integrated pause control on both Host and Viewer sides (`crates/host/src/engine.rs` and `crates/viewer/src/session.rs`).
- **Speaker Mute:** Integrated host loopback audio mute/restore during active sessions in `crates/windows-host/src/audio_output.rs` and `crates/host-macos/src/audio_output.rs`.
- **FFI & Native Glue:**
  - `oyna-win-ffi`: Exported `oyna_session_send_touch`, `oyna_session_send_pen`, `oyna_session_set_paused`, `oyna_session_is_paused`, `oyna_host_set_paused`, and `oyna_host_is_paused` (ABI version 6).
  - `host-ffi`: Added `send_touch`, `send_pen`, `set_paused`, and `is_paused` methods to `RemoteSession`.
  - Windows WinUI: Wired touch/pen pointer routing in `SessionWindow.xaml.cs` and added pause toggle button in `SessionWindow.xaml` and system tray menu in `TrayIcon.cs`.
  - Android Client: Standardized touch-back packets to `TYPE_TOUCH` (16 bytes) and `TYPE_PEN` (12 bytes) in `RoomPanelActivity.kt`.

### D6 & Track C: UDP Broadcast Discovery
- **Discovery Daemon:** Implemented UDP broadcast probe and responder on port 5909 in `crates/bonjour-discovery/src/broadcast.rs`.
- **Privacy & Deduplication:** Responders broadcast anonymous rotating `rid`s that only mutually trusted devices can decrypt, bypassing mDNS multicast blocks in school and office networks.

### D7 & Track C: Bad Wi-Fi & Robust Transport
- **Delay-Gradient ABR:** Implemented one-way delay estimation in `crates/oyna-transport/src/abr.rs` with fine-grained timestamping on OYN2 packets to detect queuing before packet loss.
- **TCP Fallback:** Added automatic fallback to TLS TCP on startup (1s without OYN2) and mid-session (3s timeout), plus manual fallback API:
  - `oyna_viewer::SessionHandle::trigger_tcp_fallback()`
  - `oyna_session_trigger_tcp_fallback()` in `oyna-win-ffi`
  - `RemoteSession::trigger_tcp_fallback()` in `host-ffi`
  - Windows WinUI: Added `FallbackTcpButton` ("Use TCP") and global hotkey (`Ctrl+Shift+T`) in `SessionWindow.xaml` and `SessionWindow.xaml.cs` quietly displaying `"Using a slower connection"`.
- **Wi-Fi Priority Marking:** Added DSCP/WMM QoS marking in `crates/oyna-transport/src/qos_windows.rs` and `wifi_windows.rs`.

### D8 & Track B: Sub-Second Connect & Resumption
- **TLS 1.3 Session Ticket Resumption:** Fast resumption avoiding full multi-roundtrip handshakes in `crates/core/src/session/resumption.rs` and `crates/viewer/src/resume.rs`.
- **Shared Pre-connect Pool:** Added process-wide shared standby pre-connect pool in `crates/viewer/src/connect.rs` allowing seamless pre-connection reuse across runtime instances.
- **Speculative Hover & Focus Pre-connect (Windows WinUI & UniFFI):**
  - `oyna-win-ffi`: Exported `oyna_session_pre_connect` and `oyna_session_cancel_pre_connect` (ABI version 7).
  - `host-ffi`: Added `pre_connect_host` and `cancel_pre_connect`.
  - Windows WinUI: Wired pointer entered/exited and keyboard got-focus/lost-focus events on `HostsList` items in `MainWindow.xaml.cs` to start speculative pre-connections with a 3-second expiry timer on mains power.
- **Pre-connect & Encoder Warming:** Speculative pre-connection on card hover/focus in `crates/viewer/src/session.rs` and `crates/host/src/engine.rs`. Exposed via `oyna_session_is_preconnected` / `oyna_session_activate` in FFI.
- **Fast Resume Token (SC2):** Short-lived reconnect tokens in `crates/host/src/resume.rs` and `crates/protocol/src/resume.rs`.

### D9 & Track B: Session Takeover ("Move Here")
- **Seamless Transfer:** Implemented `crates/host/src/takeover.rs` enabling single-tap transfer of active desktop sessions between trusted devices while notifying the replaced viewer.

### D3 & Track A: One-Click Recast & Room Persistence (Windows WinUI)
- **Room Persistence:** Implemented `RoomSettings` in `windows-app/Oyna.WinUI/RoomSettings.cs` storing the last casted room endpoint in `%LOCALAPPDATA%\OynaData\room_cast.txt`.
- **System Tray One-Click Recast:** Updated `TrayIcon.cs` to show `"Cast to {RoomName}"` (e.g. `"Cast to Room 204"`) at the top of the menu when a room is remembered, executing one-click dial-out casting via `Native.oyna_host_cast_to`.
- **Main UI Dialog:** Added "Cast to Room…" button in `MainWindow.xaml` and `MainWindow.xaml.cs` allowing teachers to enter/change target room endpoints.

### D7 & Milestone 1/7: QUIC vs. OYN2 2.4 GHz Benchmark
- **Channel Simulation:** Implemented `crates/oyna-transport/tests/quic_vs_oyn2.rs` modeling 2.4 GHz channel conditions (3% random packet loss, 15ms base RTT, and coexistence jitter).
- **Metric Verification:** Verified that OYN2 with Reed-Solomon FEC + delay-gradient ABR achieves p95 latency <= 60 ms and 0 freeze events > 200ms, decisively outperforming reactive datagram loops without FEC.
- **FEC Shard Metric Wire-Up:** Connected `FrameAssembler::take_fec_recovered()` to `ReceiverReport::fec_recovered_packets` in `crates/oyna-transport/src/reassembler.rs` and `receiver.rs`.

### N8 & Track B: Mobile QR Scan-to-Pair (Android & iOS)
- **Android Deep Link Handling:** Added `oyna://` scheme intent filter in `android-client/app/src/main/AndroidManifest.xml` and `applyScanData` in `ConnectActivity.kt` using `uniffi.oyna_core_ffi.parseScanPayload`.
- **iOS Scan-to-Pair Pipeline:** Implemented `AsyncCoreTls.pairScan` in `apple-client-core/Sources/OynaStreamCore/AsyncCoreTls.swift` using `beginPairingScanInitiator`. Wired `HostTransport.pairScan` and `.onOpenURL` in `ClientRootView.swift` and `ClientSession.swift` for instant zero-prompt pairing when scanning desktop QR codes with the camera.

### D3 & Track A: Windows WinUI Recast Keyboard Accelerator
- **Global Accelerator:** Added `<KeyboardAccelerator Key="C" Modifiers="Control,Shift" />` in `MainWindow.xaml` and `MainWindow.xaml.cs` to trigger one-click recast directly via hotkey without touching the mouse.

### D4 & Track A: Android Classroom Panel Second-Caster Stream Handover
- **Graceful Handover:** Completed `pendingSocket` / `pendingSocketOut` retention in `RoomPanelActivity.kt`. When the panel confirms a switch (`accept = true`), the old laptop socket is gracefully closed, the new laptop socket takes over video decoding and touch-back, and the honest-state badge updates. If declined (`accept = false`), the pending connection closes cleanly without disturbing the active stream.

### D3, D5 & D6: Android Classroom Panel mDNS, UDP Broadcast & OYN1 Framing
- **mDNS Service Advertising (D3):** Integrated `NsdManager` in `RoomPanelActivity.kt` registering `_oyna._tcp` on port 5901 with `role="room"`, `state="ready"|"busy"`, and room name attributes. Dynamically re-advertises when the room is renamed in Admin Settings or when casting state changes.
- **UDP Broadcast Responder (D6):** Added background UDP responder on port 5909 (`OYNA_DISCOVERY_PORT`). Handles `OYNA_PROBE_V1` discovery queries and replies with `OYNA_RESP_V1:{"role":"room","state":"...","port":5901,"ver":"1"}` to ensure instant discovery on multicast-blocking school and enterprise networks.
- **OYN1 Wire-Exact Framing & Stream Reader (D5):** Standardized touch-back packets to 16-byte OYN1 frames (`"OYN1"`, kind 34 for touch, kind 35 for pen). Implemented streaming reader loop on `activeSocket.getInputStream()` to parse incoming OYN1 frames, automatically handle `CONTROL_PAUSE` (24) to toggle pause watermark, respond to pings, and cleanly trigger `disconnectActiveCast()` upon stream EOF or network disconnection.

### D5 & Track D: iOS Client Native Pause & Fallback TCP Controls
- **Swift OYN1 Packet Extensions:** Added `OYN1Packet.touch`, `OYN1Packet.pen`, `OYN1Packet.pause`, and `OYN1Packet.fallbackTcp` in `apple-client-core/Sources/OynaStreamCore/OYN1Packet.swift`.
- **Client Session Management:** Implemented `isPaused`, `setPaused`, `togglePause`, `triggerTcpFallback`, `sendTouch`, and `sendPen` on `ClientSession` in `ios-client/Sources/Connection/ClientSession.swift`.
- **UI Capsule Actions & Watermark:** Added "Pause video" / "Resume video" and "Use TCP connection" buttons to the session floating capsule menu, along with a calm "Paused" watermark overlay in `SessionView.swift`.
- **UniFFI Swift Generation & Package Tests:** Regenerated UniFFI Swift bindings for `apple-client-core` with `begin_pairing_scan_initiator` export, verified that `swift build --package-path apple-client-core` compiles with 0 errors, and all 44 unit and integration tests in `swift test --package-path apple-client-core` pass.

---

## 2. Verification Results

All automated checks passed cleanly without warnings or errors:

| Check | Target / Command | Status | Notes |
|---|---|---|---|
| Rust Format | `cargo fmt --all -- --check` | **PASS** | Formatted across all crates |
| Rust Linter | `cargo clippy --workspace --all-targets -- -D warnings` | **PASS** | Zero clippy warnings, all unsafe blocks documented |
| Unit & Integration Tests | `cargo test --workspace --exclude oyna-tauri` | **PASS** | All crates passed (including `oyna-win-ffi` 17 tests, `core` 116 tests, `discovery` 13 tests, `quic_vs_oyn2` test) |
| Apple Swift Core Build | `swift build --package-path apple-client-core` | **PASS** | Swift 6.3 build complete with 0 errors |
| Apple Swift Test Suite | `swift test --package-path apple-client-core` | **PASS** | 44 tests passed in 3 test suites |
| Frontend Typecheck | `npm --prefix ui run typecheck` | **PASS** | `tsc --noEmit` exited 0 |
| IPC Consistency | `npm run check:ipc` | **PASS** | 49 IPC commands checked and verified |
| Frontend Linter | `npm --prefix ui run lint` | **PASS** | ESLint exited 0 with 0 warnings |
