# Task 12: Live OrchardStream Integration, Real File Transfer & 120Hz Scroll Ticker

## 1. Objective
Connect the newly created `crates/orchard-stream` engine, drag-and-drop file transfer overlay, and kinetic scroll physics into the live runtime so none of these features remain simulated or standalone stubs.

---

## 2. Current Stubs & Unwired Components Identified in Audit

### 2.1 `StreamEngine` Is Never Fed Real Frames (`src-tauri/src/main.rs` L401 & `session.rs`)
- **Current State**:
  - `AppState` (`main.rs:401`) instantiates a `Mutex<StreamEngine>`, and `MacViewport.tsx` (`L84`) polls `get_streaming_metrics` every 2 seconds to display in `TelemetryOverlay.tsx`.
  - However, neither `session.rs` (viewer) nor `host.rs` (host) ever updates `StreamEngine` with real frame sizes, byte counts, decode times, or RTT! As a result, `get_streaming_metrics` always returns the static default values (`fps: 60`, `bandwidth_kbps: 0`, `rtt_ms: 1.5`).
- **Implementation Plan**:
  1. **Real-Time Client Telemetry Tracking in `src-tauri/src/session.rs`**:
     - In the reader loop of `session.rs` (`L199–262`), measure the wall-clock decode duration (`let t0 = Instant::now();`) and total compressed/uncompressed bytes received per second.
     - Feed `(bytes_received, decode_elapsed_ms, frame_w, frame_h)` into `AppState.stream_engine` (or per-session `SessionMetrics` stored in `MacSessionHandle`) so `get_streaming_metrics(mac_id)` reports **live, accurate Mbps bitrate, FPS, decode latency, and tile counts** for the active session!
  2. **Wire `StreamEngine` & `FecEncoder` into Host Mode (`src-tauri/src/host.rs`)**:
     - When `StreamingQualityMode::LanBroadcast` is active while hosting, feed encoded frames through `crates/orchard-stream/src/multicast.rs` (`FecEncoder`) over a UDP multicast socket (`239.255.77.88:5991`) so LAN peers can join the broadcast stream.

### 2.2 Drag-and-Drop File Transfer Is a Simulated `setInterval` (`ui/src/components/MacViewport.tsx` L141–163)
- **Current State**:
  - In [`MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (L141–163), `handleDropFiles` runs a fake `setInterval` (`current += 20` every `120ms`) and never reads the file bytes or invokes a backend Tauri command!
- **Implementation Plan**:
  1. **Backend File Transfer Receiver & Sender (`src-tauri/src/file_transfer.rs` + `crates/rfb-protocol`)**:
     - Add a Tauri command `transfer_file_to_peer(mac_id: String, file_name: String, data: Vec<u8>) -> Result<String, String>`.
     - When connected to an **OrchardPane Host**, send chunked `ControlMessage::FileChunk { transfer_id, file_name, offset, total_bytes, data, is_last }` messages (using RFB extension message type `251` or OrchardStream control channel), which the Host writes safely into the user's `Downloads/OrchardPane/` directory (sanitizing `file_name` with `std::path::Path::file_name` to prevent path traversal!).
     - Emit real `"file-transfer-progress"` events (`{ mac_id, file_name, pct }`) back to `MacViewport.tsx` as chunks are written to the socket.

### 2.3 120Hz Smooth Scroll Inertia Loop (`src-tauri/src/main.rs` L196–227)
- **Current State**:
  - `send_wheel_event` calls `bridge.push_wheel_impulse(delta_x, delta_y)` and calls `bridge.step_inertia()` **only once** per incoming DOM `wheel` event. Any remaining velocity in `scroll_velocity_x/y` sits in `MacInputBridge` forever until the next scroll event.
- **Implementation Plan**:
  1. In [`crates/mac-input-bridge/src/lib.rs`](../../../crates/mac-input-bridge/src/lib.rs) (`L168–184`), normalize incoming browser `delta_y` (e.g., `100.0` or `120.0` per physical wheel notch on Windows) so a single notch queues a smooth decaying impulse across ~8–12 ticks at `120Hz` rather than spiking to `35.0` on frame 1.
  2. In `src-tauri/src/main.rs` (`send_wheel_event`), after calling `push_wheel_impulse`, spawn/wake a lightweight `8ms` (`120Hz`) decay loop that repeatedly calls `bridge.step_inertia()` and sends `SessionCommand::WheelSteps { x, y, steps_x, steps_y }` until `step_inertia()` returns `(0, 0)`.

---

## 3. Verification & Acceptance Criteria
- [ ] Opening the Telemetry Overlay (`Ctrl+Shift+I` or `📊 Stats`) during a live session displays real-time fluctuating `Mbps` bandwidth, `Decode ms`, and frame/tile counters matching actual network traffic.
- [ ] Dropping a file onto `FileDropOverlay` transfers the actual file bytes to the remote OrchardPane Host's `Downloads/OrchardPane/` directory and reports real progress.
- [ ] Scrolling a single notch on a Windows mouse wheel produces a smooth, decaying multi-step scroll on the remote machine and leaves `scroll_velocity_x/y == 0.0` when complete.
