# Spike D8: TLS 1.3 Session Ticket Resumption / Sub-Second Connect

**Date:** 2026-11-05  
**Component:** `crates/core`, `crates/device`, `crates/viewer`, `src-tauri`, `ui`  
**Relevant Plans:** Phase 2 (D8: Connect in under a second; Effortless Connection) & Plan 18 SC1

---

## 1. Executive Summary

Cold-starting a remote desktop stream with mutual TLS 1.3 authentication typically takes several round trips (2-RTT) and significant cryptographic overhead:
1. TCP handshake (1 RTT)
2. TLS 1.3 mutual handshake: ClientHello + ServerHello + encrypted certificates + Ed25519 signature exchanges + key derivation (1-2 RTT, 30–100 ms)
3. Hello and acknowledgement exchange (1 RTT, 15–30 ms)

Phase 2 D8 and Plan 18 SC1 eliminate this handshake overhead for trusted devices through **TLS 1.3 Session Ticket Resumption**:
- **1-RTT Resumption (`psk_dhe_ke` only)**: Subsequent connections between paired/trusted devices present an unexpired session ticket issued by the host. The handshake completes in 1 RTT with fresh Diffie-Hellman ephemeral keys (preserving forward secrecy) and 0-RTT early data strictly disabled.
- **Single-Use Tickets & 10-Minute Expiry**: Host tickets are stateful and removed from the ticket store the moment they are presented, preventing ticket replay attacks. Tickets automatically expire after 10 minutes (`TICKET_LIFETIME = Duration::from_mins(10)`).
- **Identity Re-Verification**: Rustls skips certificate re-verification on resumed handshakes by design; Oyna explicitly validates the peer identity key against the live `TrustStore` on every resumed handshake. Revoked devices are refused immediately.
- **Persistent Server Tickets across Host Restarts**: Active unexpired tickets are serialized to `tickets.json` in `data_dir` with remaining lifetimes intact, allowing returning trusted viewers to resume across host process restarts.
- **Observability & Telemetry**:
  - `resumed: bool` is exposed through `SessionSecrets`, `SessionAccepted`, `StreamInfo`, and `StreamMetricsSnapshot`.
  - `connect_duration_ms: u32` is measured from TCP start to handshake completion and reported via desktop IPC (`ui/src/types/ipc.ts`).

---

## 2. Technical Architecture

### Core Resumption Engine (`crates/core/src/session/resumption.rs`)

1. **`ExportedServerTicket`**:
   - Holds `key: Vec<u8>`, `value: Vec<u8>`, and `remaining_secs: u64`.
   - Serialized with `serde` for persistence across host restarts.
2. **`Resumption::export_server_tickets(&self) -> Vec<ExportedServerTicket>`**:
   - Queries active unexpired server tickets from `TicketStore` and computes remaining seconds.
3. **`Resumption::import_server_tickets(&self, tickets: Vec<ExportedServerTicket>)`**:
   - Restores tickets with expirations based on current `Instant::now() + Duration::from_secs(remaining_secs)`.
4. **Security Invariants**:
   - TLS 1.3 only; `psk_dhe_ke` mode only (forward secrecy on every session).
   - Single-use stateful consumption (`TicketStore::take`).
   - 0-RTT early data disabled.

### Device Runtime & Host Acceptor (`crates/device`)

1. **`DeviceRuntime` Persistence**:
   - On `open()`, inspects `data_dir/tickets.json` and loads unexpired tickets into the runtime's shared `Resumption` store.
   - `persist_tickets(&self, data_dir: &Path) -> Result<(), DeviceError>` writes current unexpired tickets or deletes the file when empty.
2. **`viewer::SessionSecrets` & `host::SessionAccepted`**:
   - Added `pub resumed: bool` indicating `connection.handshake_kind() == Some(rustls::HandshakeKind::Resumed)`.
   - Host `accept_session` extracts `resumed` after verifying that the peer identity remains in `TrustStore`.

### Viewer Stream Info & Metrics (`crates/viewer`)

1. **`StreamInfo` (`crates/viewer/src/sink.rs`)**:
   - Added `pub tls_resumed: bool` and `pub connect_duration_ms: u32`.
2. **`ViewerRuntime::open` (`crates/viewer/src/connect.rs`)**:
   - Measures time from `connect_start = Instant::now()` to `HelloAck` processing.
   - Captures `connected.tls_resumed` from `SessionSecrets`.
3. **`StreamMetricsSnapshot` (`crates/viewer/src/metrics.rs`)**:
   - Exposes `tls_resumed` and `connect_duration_ms` alongside latency and loss metrics.

### Desktop App IPC & UI (`src-tauri`, `ui`)

1. **`src-tauri/src/stream_client.rs`**:
   - Added `tls_resumed: Option<bool>` and `connect_duration_ms: Option<u32>` to `StreamInfo`.
   - Populated on handshake completion and passed to the frontend.
2. **`ui/src/types/ipc.ts`**:
   - Updated `OynaStreamInfo` interface with `tlsResumed?: boolean` and `connectDurationMs?: number`.
   - Verified strict type checking (`noImplicitAny`, zero `any`).

---

## 3. Verification & Test Evidence

### Rust Automated Test Suites

1. **`crates/core` Unit Tests**:
   - `test_server_ticket_export_and_import`: Verifies export, restoration, ticket count, and single-use retrieval.
   - `a_ticket_is_single_use`: Proves tickets cannot be replayed.
   - `an_expired_ticket_is_refused`: Proves expired tickets fail.
   - `the_store_keeps_its_capacity`: Proves LRU pruning when capacity (64) is reached.
2. **`crates/device` Integration Tests**:
   - `a_reconnect_resumes_tls_and_still_reports_the_same_keys`:
     - Connection 1: `first.resumed == false`, `tls.handshake_kind() == Full`, receives session ticket.
     - Connection 2: `resumed.resumed == true`, `tls.handshake_kind() == Resumed`, identical peer identity, freshly derived media secret (`resumed.media_secret != first.media_secret`).
   - `server_tickets_persist_across_host_restart_and_resume`:
     - Host connects, issues tickets, calls `host_runtime.persist_tickets()`.
     - Host is dropped and restarted with new `DeviceRuntime` from the same directory.
     - Viewer reconnects: connection 2 resumes successfully (`HandshakeKind::Resumed`, `resumed == true`).
3. **`crates/viewer` Device TLS Test**:
   - `a_paired_device_resumes_tls_session_ticket_on_second_connection`:
     - Connects connection 1: `handle1.info().tls_resumed == false`, `connect_duration_ms > 0`.
     - Keyframe received, session 1 closed.
     - Connects connection 2: `handle2.info().tls_resumed == true`, `connect_duration_ms > 0`, `metrics.tls_resumed == true`.

### Quality & Standards Compliance

- `cargo fmt --all -- --check`: Passed
- `cargo clippy --workspace --all-targets -- -D warnings`: Passed (0 warnings)
- `npm run check:ipc`: Passed (47 commands checked, 48 defined in Rust)
- `npm --prefix ui run typecheck`: Passed
- `npm --prefix ui run lint`: Passed
