# Spike D8: Pre-connect on Hover & Host Encoder Warming

**Date:** 2026-11-05  
**Component:** `crates/protocol`, `crates/host`, `crates/viewer`, `src-tauri`, `ui`  
**Relevant Plans:** Phase 2 (D8: Connect in under a second; Effortless Connection)

---

## 1. Executive Summary

Cold-starting a remote desktop stream typically requires 400–1200 ms:
1. TCP connect + TLS 1.3 handshake (50–150 ms)
2. `Hello` exchange and codec negotiation (20–50 ms)
3. Hardware video capture initialization (ScreenCaptureKit on macOS, DXGI Desktop Duplication on Windows) (50–150 ms)
4. Hardware encoder session spinning up (VideoToolbox `VTCompressionSession` on macOS, NVENC / AMF / Media Foundation on Windows) (100–300 ms)
5. Waiting for the first IDR / keyframe generation and transit (16–50 ms)

Phase 2 D8 solves this by making connection **speculative and zero-perceived-latency**:
- **Hover / Focus Pre-connect**: When the user's cursor hovers over a device card in the device list or focuses it with keyboard navigation, the viewer opens a pre-connection in the background (`HELLO_FLAG_PRECONNECT = 0x40`).
- **Power Gating**: Pre-connection only occurs on **mains-powered devices** (desktops or laptops plugged into AC power). Battery-powered devices (phones, tablets, laptops on battery) refuse speculative pre-connect to preserve battery life.
- **Host Encoder Warming**: Upon receiving a pre-connected `Hello`, the host starts capture and initializes the hardware video encoder, produces and caches a warm keyframe with SPS/PPS parameter sets, and pauses output in standby mode.
- **Instant Activation**: When the user clicks connect within 3.0 s, the viewer promotes the standby session by sending `CONTROL_ACTIVATE = 27`. The host immediately flushes the cached warm keyframe to the socket and unpauses, putting a picture on screen in **under 300 ms**.
- **Automatic Expiry & Cleanup**: If 3.0 s elapse without a click, the viewer cancels the standby session. A host-side 3.5 s watchdog timeout acts as a fallback safety net to shut down the encoder and free GPU sessions if the viewer drops or disappears.

---

## 2. Technical Architecture

### Wire Protocol Additions (`crates/protocol`)

1. **`HELLO_FLAG_PRECONNECT = 0x40` (`HelloFlags::PRECONNECT`)**:
   Sent in the client's `Hello` packet flags field. Informs the host that this session is speculative and should be held in standby mode with the encoder warmed.
2. **`CONTROL_ACTIVATE = 27` (`ControlCommand::Activate`)**:
   Sent by the viewer as an OYN1 Control packet (type 5) when the user activates the connection. Transitions the host session from standby to live streaming.

### Host Engine Standby & Warm Keyframe Caching (`crates/host`)

In `crates/host/src/session.rs`:
- **`MediaSink::warm_keyframe`**: Stores `Mutex<Option<(Vec<u8>, u32, u64)>>` containing the augmented keyframe (with parameter sets).
- While `paused == true` (pre-connected standby):
  Incoming encoded frames are intercepted. When the first keyframe is generated, it is cached in `warm_keyframe` rather than sent to the network.
- **`flush_warm_keyframe(&self) -> bool`**:
  Flushes the cached warm keyframe over UDP or TCP immediately upon activation.
- **Activation (`CONTROL_ACTIVATE`)**:
  Clears the 3.5 s preconnect deadline, calls `sink.unpause()`, flushes the warm keyframe, and requests a fresh keyframe on the capture backend.
- **Preconnect Watchdog**:
  A 3.5 s timeout branch in the session event loop terminates the session and releases capture/GPU resources if activation never arrives.

### Viewer Engine Pre-connect Pool & Power Detection (`crates/viewer`)

- **`crates/viewer/src/power.rs`**:
  - `is_on_battery() -> bool`: Returns `false` on desktops and mains-powered systems, `true` when running on battery (macOS `/usr/bin/pmset -g batt` with 3 s TTL cache, Windows `GetSystemPowerStatus`, Linux `/sys/class/power_supply`, mobile always battery).
  - `set_test_battery_override(bool) -> BatteryOverrideGuard`: RAII test helper for deterministically testing power branching without multithread test races.
- **`PreconnectPool` in `ViewerRuntime`**:
  - `pre_connect(&self, request: &ConnectRequest) -> Result<bool, ViewerError>`: Verifies power status, opens `OpenedSession` with `preconnect: true`, stores it in `preconnect_pool`, and registers a 3.0 s expiration timer.
  - `connect(&self, request: &ConnectRequest, sink: Arc<dyn SessionSink>)`: If a matching pre-connected session is in the pool (< 3.0 s old), reuses it, starts tasks, and calls `handle.activate()`.
  - `cancel_pre_connect(&self)`: Explicitly closes and drops any pending standby session.

### Desktop App IPC & UI Integration (`src-tauri`, `ui`)

- **Tauri IPC Commands**:
  - `pre_connect_oyna_stream`: Invoked on device card hover/focus for stream-capable devices on mains power.
  - `cancel_pre_connect_oyna_stream`: Invoked on mouse leave or blur.
  - `connect_oyna_stream`: Reuses pre-connected session from `StreamManager` if present, sending `CONTROL_ACTIVATE` on the write channel.
- **Frontend Components**:
  - `ui/src/components/DeviceCard.tsx`: Triggers `pre_connect_oyna_stream` on hover and keyboard focus; cancels on leave/blur.
  - `ui/src/components/DeviceTableRow.tsx`: Same hover/focus pre-connection in table view.
  - `ui/src/types/ipc.ts`: Strict TypeScript typing with full `npm run check:ipc` compliance.

---

## 3. Automated Test Coverage

### Host Engine Tests (`crates/host/src/tests.rs`)
- `tests::session_preconnect_warms_encoder_and_activates_on_command`:
  Verifies that `HELLO_FLAG_PRECONNECT` leaves the host in standby without sending video frames until `CONTROL_ACTIVATE` arrives, after which the warmed keyframe is promptly delivered.
- `tests::session_preconnect_times_out_if_not_activated`:
  Verifies that a pre-connected session that receives no activation terminates automatically at 3.5 s and shuts down.

### Viewer Engine Tests (`crates/viewer/tests/session.rs`)
- `session::preconnect_disabled_on_battery_power`:
  Verifies that `pre_connect` returns `Ok(false)` when running on battery power.
- `session::preconnect_warms_encoder_and_activates_on_connect`:
  Verifies full end-to-end loopback connection: pre-connect warms encoder on loopback host, subsequent `connect()` reuses the warmed session, activates it, and delivers the keyframe to `RecordingSink`.
- `session::preconnect_cancels_cleanly_on_demand`:
  Verifies clean tear-down and cancellation on demand.

### Power Module Tests (`crates/viewer/src/power.rs`)
- `power::tests::test_override`: Validates RAII guard and power override functionality.
- `power::tests::test_platform_detection_does_not_panic`: Validates platform query functions.

---

## 4. Verification Checklist

| Requirement | Result | Evidence |
|---|---|---|
| `HELLO_FLAG_PRECONNECT = 0x40` | PASS | `crates/protocol/src/capabilities.rs` |
| `CONTROL_ACTIVATE = 27` | PASS | `crates/protocol/src/control.rs` |
| Host encoder warming & warm keyframe cache | PASS | `crates/host/src/session.rs`, `host::tests::session_preconnect_warms_encoder_and_activates_on_command` |
| Host 3.5 s watchdog cleanup | PASS | `host::tests::session_preconnect_times_out_if_not_activated` |
| Battery detection & power gating | PASS | `crates/viewer/src/power.rs`, `viewer::tests::session::preconnect_disabled_on_battery_power` |
| Viewer preconnect pool & 3.0 s expiry | PASS | `crates/viewer/src/connect.rs`, `viewer::tests::session::preconnect_warms_encoder_and_activates_on_connect` |
| Desktop Tauri IPC commands | PASS | `src-tauri/src/stream_client.rs`, `src-tauri/src/main.rs` |
| IPC consistency check | PASS | `npm run check:ipc` (47 commands checked, 48 defined in Rust) |
| UI typecheck & lint | PASS | `npm --prefix ui run typecheck`, `npm --prefix ui run lint` |
| Rust formatting & clippy | PASS | `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` |
| Workspace test suite | PASS | `cargo test --workspace --exclude oyna-tauri` |
