# Phase 2 D1 Verification Report: Reverse Dial-Out Casting (Track A)

## 1. Architectural Overview & Problem Context
In enterprise and education network topologies (classrooms, lecture halls, corporate meeting spaces), laptop firewalls and strict local IT policies frequently block inbound TCP/UDP ports. However, classroom panels, projectors, or conference room displays (acting as receiving viewers) are stationary devices configured to listen on fixed network ports (e.g., 5901).

Under **Phase 2 D1 (Reverse Dial-Out Path)**:
- The **Laptop (Casting Host)** dials outbound to the **Panel (Viewer)** via standard TCP/TLS.
- **Mutual TLS 1.3** authenticates both devices' identity keys. Both endpoints verify that the peer holds `Permissions::CAST` or `Permissions::VIEW` (contained in `Permissions::ROOM`).
- Roles then flip at the application protocol layer:
  - The Panel acts as the viewer, transmitting an initial `Hello` packet with `HELLO_FLAG_ROLE_REVERSE = 0x08` and its display geometry.
  - The Laptop acts as the host, accepting the `Hello`, returning `HelloAck`, and streaming encoded video and audio frames to the panel.
  - The Panel sends touch digitizer (`TouchEvent`, type 34) and active pen (`PenEvent`, type 35) packets back to the laptop host, which injects them into the host OS.

```
+---------------------+                      +----------------------+
| Laptop (Host)       |                      | Classroom Panel (Rx) |
| Identity: Student   |                      | Identity: Panel      |
+----------+----------+                      +----------+-----------+
           |                                            |
           | 1. Outbound TCP connect (panel_ip:5901)    |
           +------------------------------------------->| (TcpListener)
           |                                            |
           | 2. Mutual TLS 1.3 Handshake                |
           |<==========================================>| HostAcceptor
           |    - Host: Device Identity Certificate     |
           |    - Panel: Device Identity Certificate    |
           |    - Verify Permissions::CAST / VIEW       |
           |                                            |
           | 3. Hello (flags |= ROLE_REVERSE 0x08)      |
           |<-------------------------------------------+ (Viewer sends Hello)
           |                                            |
           | 4. HelloAck (status: 0, negotiated codec)  |
           +------------------------------------------->|
           |                                            |
           | 5. Video & Audio Stream (OYN1 / OYN2)      |
           +===========================================>|
           |                                            |
           | 6. TouchEvent (34) & PenEvent (35)         |
           |<-------------------------------------------+ (Interactive touch-back)
           |    - Injected via InputSink                |
```

---

## 2. Implementation Details

### A. Viewer / Panel Runtime (`crates/viewer/src/connect.rs`)
1. **`ConnectRequest` Extensions**:
   - Added `pub role_reverse: bool` to `ConnectRequest`.
   - Added `ConnectRequest::for_cast(width, height, fps)` factory setting `Auth::Device`, `role_reverse: true`, and offering `CodecSet::ALL`.
2. **Wire Flag Integration**:
   - Integrated `HELLO_FLAG_ROLE_REVERSE` (`0x08`) into hello negotiation flags:
     ```rust
     | (if request.role_reverse {
         HELLO_FLAG_ROLE_REVERSE
     } else {
         0
     })
     ```
3. **Inbound Handshake Refactoring (`open_connected`)**:
   - Split `open` into transport establishment and `open_connected(...)` to share the entire OYN1 handshake, UDP punch, and QoS configuration between normal outbound dialing and inbound cast acceptance.
4. **Accept Methods**:
   - `ViewerRuntime::accept_cast_session`: Validates device identity, runs `HostAcceptor`, verifies `Permissions::CAST` or `Permissions::VIEW`, and performs role-reversed handshake.
   - `ViewerRuntime::accept_cast_session_with_acceptor`: Variant accepting an external `HostAcceptor`.
   - `ViewerRuntime::accept_cast`: Starts the background `SessionHandle` for the accepted session.
   - `ViewerRuntime::accept_cast_with_acceptor`: Starts the background `SessionHandle` using a caller-provided acceptor.

### B. Host Engine (`crates/host/src/engine.rs` & `crates/windows-host`)
1. **Shutdown Signal Control**:
   - Added `dial_and_serve_with_shutdown(target, config, backends, shutdown_rx)`.
   - Gracefully cancels TCP connect, TLS mutual authentication, or active session serving when `shutdown_rx` signals `true`.
   - Maintained backward-compatible `dial_and_serve` calling `dial_and_serve_with_shutdown` with a no-op channel.
2. **Windows Host Integration (`crates/windows-host/src/host.rs`)**:
   - Added `cast_to_with_shutdown` and `cast_to_observer_with_shutdown`.
   - Exported in `crates/windows-host/src/lib.rs`.
3. **Touch and Pen Back-Channel**:
   - Panel touch contacts (`TouchEvent`) and active pen digitizer events (`PenEvent`) arriving over the reverse control connection are decoded by `crates/host/src/session.rs` and dispatched to `InputSink::touch` and `InputSink::pen`.

---

## 3. Automated Verification

### A. End-to-End Integration Tests (`crates/viewer/tests/cast_reverse.rs`)
1. `reverse_dial_out_laptop_serves_panel_displays_and_injects_touch`:
   - Panel binds `TcpListener` on localhost.
   - Laptop and Panel pair with `DeviceKind::Room` (`Permissions::ROOM = Permissions::CAST | Permissions::TOUCH_BACK`).
   - Panel invokes `accept_cast(stream, &request, sink)`.
   - Laptop invokes `dial_and_serve_with_shutdown(panel_addr, config, backends, shutdown_rx)`.
   - Mutual TLS 1.3 authenticates device certificates.
   - Panel sends `Hello` with `HELLO_FLAG_ROLE_REVERSE = 0x08`.
   - Host encodes and serves video frames; panel collects video keyframe via `RecordingSink`.
   - Panel transmits `TouchEvent` (id: 1, x: 350, y: 240) and `PenEvent` (pressure: 512, x: 400, y: 300).
   - Host's `RecordingInput` receives and injects both touch and pen events.
   - Clean session shutdown verified.
2. `reverse_dial_out_rejected_if_not_authorized_for_casting`:
   - Laptop paired with `Permissions::NONE` (no cast permission).
   - Panel rejects the incoming TLS connection with an authorization error.

### B. Verification Test Suite Results
- `cargo test -p oyna-viewer --test cast_reverse`:
  ```
  running 2 tests
  test reverse_dial_out_rejected_if_not_authorized_for_casting ... ok
  test reverse_dial_out_laptop_serves_panel_displays_and_injects_touch ... ok
  test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; finished in 0.11s
  ```
- Formatting Check: `cargo fmt --all -- --check` (Passed cleanly)
- Lint Check: `cargo clippy --workspace --all-targets -- -D warnings` (Passed with 0 warnings)
- Workspace Tests: `cargo test --workspace --exclude oyna-tauri` (All tests across all crates passed)
- IPC Consistency: `npm run check:ipc` (47 commands checked, table strictly consistent)
- Frontend Checks: `npm --prefix ui run typecheck && npm --prefix ui run lint && npm --prefix ui run build` (Passed cleanly, 0 errors, 0 warnings)
