# Task 14: Native OrchardStream Network Transport, SIMD XOR-Zstd/LZ4 Wire Codec, Live RTT Ping/Pong & UDP Multicast Broadcast

## 1. Executive Summary & Architectural Goal

In Phase 3, `crates/orchard-stream` implemented the core algorithms for **OrchardStream**:
- `ZstdDeltaTileEncoder` / `ZstdDeltaTileDecoder` (64-bit vectorized XOR delta against previous frame + Zstd level 1 or LZ4 compression, achieving 95–99% compression ratios and sub-millisecond latency on desktop/IDE workloads)
- `MulticastBroadcaster` / `MulticastReceiver` (`239.255.77.88:5991` UDP multicast with XOR Forward Error Correction)
- `StreamEngine` quality presets (`UltraText`, `BalancedAdaptive`, `HighFramerate`, `LanBroadcast`)

However, an audit of `crates/rfb-protocol` and `src-tauri` shows that **OrchardStream is currently only exercised in unit tests and local telemetry recording**:
1. **No Wire Negotiation**: When an OrchardPane Client connects to an OrchardPane Host, they still fall back to legacy RFB `ZRLE (16)` or `Raw (0)` instead of negotiating OrchardStream's SIMD XOR + Zstd/LZ4 tile encoding.
2. **Quality Mode Dropdown Not Sent Over the Wire**: Selecting `UltraText`, `HighFramerate`, or `LanBroadcast` in `MacViewport.tsx` updates the client's local `StreamEngine` struct, but never sends a control message to the remote OrchardPane Host to switch its encoder between Zstd, LZ4, or UDP Multicast!
3. **Static `1.5ms` RTT**: `StreamingMetrics.rtt_ms` remains hardcoded at `1.5` because no live Ping/Pong control frames are exchanged over the active session.

This task wires **OrchardStream end-to-end across the network** between OrchardPane Clients and Hosts while preserving 100% backward compatibility with standard VNC and Apple Screen Sharing (`RFB 003.889`) servers.

---

## 2. Step-by-Step Implementation Plan

### Step 1: Add OrchardStream Encodings & Wire Messages to `crates/rfb-protocol`

1. **Add `Encoding::OrchardXorZstd (-320)` in `crates/rfb-protocol/src/encodings.rs`**:
   - Add `OrchardXorZstd` to `pub enum Encoding` with code `-320`.
   - Include `Encoding::OrchardXorZstd` at the **top** of the client's `set_encodings` list in [`crates/rfb-protocol/src/lib.rs`](file:///D:/projects/rust/orchardpane/crates/rfb-protocol/src/lib.rs#L213-L224) (right before `Encoding::Zrle`). Standard VNC / Apple servers safely ignore unknownencoding codes per RFC 6143, whereas an OrchardPane Host Server will detect `-320` and activate **OrchardStream SIMD XOR + Zstd/LZ4 mode**!

2. **Add `OrchardXorZstd (-320)` Encoding & Decoding in `crates/rfb-protocol`**:
   - Add `zstd = "0.13"` and `lz4_flex = "0.11"` (workspace dependencies) to `crates/rfb-protocol/Cargo.toml`.
   - In [`crates/rfb-protocol/src/decoder.rs`](file:///D:/projects/rust/orchardpane/crates/rfb-protocol/src/decoder.rs):
     - Handle `encoding == -320`:
       - Read `payload_len = stream.read_u32().await? as usize` and `payload` (`vec![0u8; payload_len]`).
       - Extract the previous RGBA pixels for `(x, y, w, h)` from `self.canvas_rgba` using `self.extract_rect(x, y, w, h)`.
       - Decode the payload (1-byte flags: `0x01 = XOR delta`, `0x02 = LZ4 vs Zstd`; 4-byte LE uncompressed length; compressed bytes) and XOR against `prev_rect` to reconstruct bit-exact `rgba`, then call `self.blit_rect(x, y, w, h, &rgba)` and return `Ok(Some(DecodedUpdate::Rect(DirtyRect { x, y, width: w, height: h, rgba })))`.
   - In [`crates/rfb-protocol/src/server.rs`](file:///D:/projects/rust/orchardpane/crates/rfb-protocol/src/server.rs):
     - Track `supports_orchard_stream = Arc::new(AtomicBool::new(false))` when `SetEncodings` includes `-320`.
     - Track per-client `prev_client_rgba: Vec<u8>` (sized `frame.width * frame.height * 4`) and `use_lz4 = Arc::new(AtomicBool::new(false))` in `handle_client_session`.
     - When `supports_orchard_stream` is `true`, encode each dirty rect with `-320i32.to_be_bytes()` using 64-bit vectorized XOR delta against `prev_client_rgba` + Zstd level 1 (or LZ4 when `HighFramerate` mode is requested by the client), and update `prev_client_rgba`!

---

### Step 2: Add Live RTT Ping/Pong & Remote Quality Mode Control (`msg_type 252`)

1. **Wire Bi-Directional Control Extension (`msg_type 252`) in `crates/rfb-protocol/src/lib.rs` & `server.rs`**:
   - Define a lightweight control payload enum in `crates/rfb-protocol`:
     ```rust
     #[derive(Debug, Clone, Serialize, Deserialize)]
     pub enum OrchardWireControl {
         Ping { timestamp_us: u64 },
         Pong { timestamp_us: u64 },
         SetQualityMode { mode: String },
     }
     ```
   - On `RfbWriter` (`crates/rfb-protocol/src/lib.rs`), add `pub async fn send_orchard_control(&mut self, ctrl: &OrchardWireControl) -> Result<(), RfbError>` which writes `[252u8, len (u32 BE), json_bytes...]`.
   - In `server.rs` (`read_task`), handle `msg_type == 252`:
     - Read `len: u32` and `payload`.
     - If `OrchardWireControl::Ping { timestamp_us }`, forward via an internal channel to `write_task` so `write_task` immediately replies with `[252u8, len (u32 BE), Pong { timestamp_us }]`.
     - If `OrchardWireControl::SetQualityMode { mode }`:
       - If `mode == "HighFramerate"`, set `use_lz4.store(true, Ordering::SeqCst)` (ultra-fast LZ4 XOR delta).
       - Otherwise (`UltraText` / `BalancedAdaptive`), set `use_lz4.store(false, Ordering::SeqCst)` (high-ratio Zstd level 1 XOR delta).
       - Also emit `GuestEvent::QualityModeChanged { guest_id, mode }` so `src-tauri/src/host.rs` can toggle `MulticastBroadcaster` when `mode == "LanBroadcast"`.
   - In `RfbReader::read_next_event` (`crates/rfb-protocol/src/lib.rs`), handle `msg_type == 252`:
     - Parse `OrchardWireControl::Pong { timestamp_us }` and return `ServerEvent::Pong { timestamp_us }`.

2. **Measure Live RTT in `src-tauri/src/session.rs` & Forward `set_streaming_quality_mode` in `src-tauri/src/main.rs`**:
   - In `src-tauri/src/session.rs`:
     - Add `SessionCommand::SetQualityMode(String)`.
     - Only when connected to an OrchardPane host (or after receiving `-320` updates / when `server_init.desktop_name.contains("OrchardPane")`), send `OrchardWireControl::Ping` every 2 seconds (`interval(Duration::from_secs(2))`).
     - When `ServerEvent::Pong { timestamp_us }` arrives in the reader loop, compute `rtt_ms = (now_us.saturating_sub(timestamp_us)) as f64 / 1000.0`, lock `engine_reader`, and update `engine.metrics.rtt_ms = rtt_ms`!
   - In `src-tauri/src/main.rs`, update `set_streaming_quality_mode`:
     - In addition to updating `state.stream_engine`, broadcast `SessionCommand::SetQualityMode(format!("{mode:?}"))` to all active sessions in `state.sessions` so the remote OrchardPane Host switches its wire encoder in real time!

---

### Step 3: Wire UDP Multicast Broadcaster in `src-tauri/src/host.rs` for `LanBroadcast` Mode

1. In [`src-tauri/src/host.rs`](file:///D:/projects/rust/orchardpane/src-tauri/src/host.rs):
   - Initialize an optional `MulticastBroadcaster::bind(orchardpane_orchard_stream::MULTICAST_PORT).await.ok()` inside `start_hosting` (wrapped in `Arc<Mutex<Option<MulticastBroadcaster>>>`) and an `AtomicBool` `lan_broadcast_active`.
   - When `GuestEvent::QualityModeChanged { mode, .. }` is received with `mode == "LanBroadcast"`, set `lan_broadcast_active.store(true, Ordering::Relaxed)`.
   - When `lan_broadcast_active` is `true` and a frame has dirty rects, pack the dirty rects via `orchardpane_rfb_protocol::pack_binary_frame_batch` and broadcast them via `broadcaster.broadcast_frame(&packed).await` using FEC parity chunks!

---

## 3. Verification & Test Suite Requirements

1. Add a unit test in `crates/rfb-protocol/src/server.rs`:
   - `test_orchard_xor_zstd_encoding_320_multi_frame_roundtrip`:
     - Encodes Frame 1 (full tile) and Frame 2 (sparse 10-pixel change) using `-320` (`OrchardXorZstd`) and decodes both through `FrameDecoder::decode_rect(..., -320)`.
     - Asserts that Frame 2's encoded payload is `< 150` bytes (vs `16,384` raw bytes) and reconstructs the exact RGBA pixels!
2. Add an E2E test in `crates/e2e-tests/src/lib.rs`:
   - `test_e2e_orchard_stream_wire_negotiation_and_ping_pong`:
     - Connects a client advertising `Encoding::OrchardXorZstd (-320)` to `start_rfb_server`, verifies the server encodes updates with encoding `-320`, and verifies `OrchardWireControl::Ping` -> `Pong` roundtrip latency measurement.
3. Run:
   - `cargo test --workspace`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cd ui && npm run typecheck && npm run lint && npm run build`
