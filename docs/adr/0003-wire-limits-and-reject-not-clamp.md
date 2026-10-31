# ADR 0003: Wire Allocation Limits and Reject-Not-Clamp Stream Parsing

## Status

Accepted (Implemented in WS-02, WS-04, WS-05, and WS-06 on `quality/base`).

## Context

Oyna parses untrusted and semi-trusted network inputs across TCP (RFB, `OYN1`) and UDP (`OYN2`, FEC multicast). Prior to the quality overhaul, multiple parsers trusted wire-supplied length fields directly (`FINDINGS.md`: `RUST-01`, `RUST-04`, `RUST-08`, `RUST-09`, `RFB-FUZZ-01..03`):
- **Pre-read heap exhaustion:** `crates/rfb-protocol/src/server.rs` allocated `vec![0u8; len as usize]` directly from wire `u32` headers for `ClientCutText` and `FileChunk` (allowing a single 8-byte header to request 4 GiB and abort the host). `ZstdDeltaTileDecoder::decode` (`crates/oyna-stream/src/tile_codec.rs`) trusted wire `u32` tile lengths and `lz4_flex::decompress_size_prepended`'s embedded 4-byte size prefix. `FrameDecoder` (`crates/rfb-protocol/src/decoder.rs`) pre-allocated full declared rectangle and canvas buffers before reading bytes from the socket.
- **Clamping without draining (TCP stream desynchronization):** In `crates/rfb-protocol/src/server.rs`, message type 252 (`OynaWireControl`) computed `let len = read_u32() as usize; vec![0u8; len.min(65536)]` and read only `len.min(65536)` bytes (`RUST-08`). When a peer sent `len > 65536`, the remaining `len - 65536` payload bytes stayed in the TCP buffer and were parsed as new RFB client messages—allowing a view-only guest to smuggle `KeyEvent` or `PointerEvent` frames past the message-level permission check.

## Decision

We enforce two protocol-wide parsing invariants (`docs/tasks/26-quality-overhaul/AGENT_BRIEF.md` §3):

1. **Validate Every Wire Length Against a Named `const MAX_*` Before Allocation or Decompression:**
   - **RFB protocol (`crates/rfb-protocol/src/limits.rs`, `decoder.rs`):** `MAX_CUT_TEXT_LEN` (1 MiB), `MAX_FILE_CHUNK_LEN` (4 MiB), `MAX_WIRE_CONTROL_LEN` (64 KiB), `MAX_REASON_LEN` (4 KiB), `MAX_DESKTOP_NAME_LEN` (1 KiB), `MAX_RECTS_PER_UPDATE` (4,096), `MAX_CURSOR_PIXELS` (256 × 256), `MAX_FRAMEBUFFER_DIMENSION` (16,384), and `MAX_FRAMEBUFFER_PIXELS` (16,384 × 8,192 = 512 MiB RGBA). Dynamic payloads grow incrementally in `READ_CHUNK_BYTES = 64 KiB` chunks (`read_exact_dynamic`) so an unfulfilled header cannot pre-allocate megabytes before bytes arrive.
   - **Tile & FEC codecs (`crates/oyna-stream/src/{tile_codec,multicast}.rs`):** `MAX_TILE_BYTES = 16,384` (64 × 64 × 4 RGBA) enforced before `zstd::bulk::decompress` and LZ4 decoding; LZ4's 4-byte size prefix is verified against the expected tile size before `decompress_into`. `FecDecoder` enforces `MAX_CHUNK_SIZE = 4,096`, `MAX_OPEN_GROUPS = 256`, `k >= 1`, `k + m <= 255`, and `shard_index < k + m`.
   - **Transport (`crates/oyna-transport/src/{packet,reassembler}.rs`, `windows-host/src/protocol.rs`, `src-tauri/src/stream_client.rs`):** `MAX_FRAME_SIZE` (64 MiB) and `MAX_CONCURRENT_FRAMES` (16) on UDP `OYN2`; `MAX_PACKET_PAYLOAD_BYTES` / `MAX_OYN1_PAYLOAD` (16 MiB) on TCP `OYN1`.
   - **Checked arithmetic:** Use `checked_mul`, `u16::try_from`, and `Rect::checked_within` instead of truncating `as` casts or saturating bounds checks.
2. **Reject (Close Stream) or Drain—Never Clamp:**
   - On client-to-host streams (`crates/rfb-protocol/src/server.rs`), `read_bounded` checks `len > max` and immediately returns `Err(RfbError::MessageTooLarge { msg_type, len, max })`, terminating the session. Full messages are parsed before `ClientMessage::requires_control()` discards unauthorized view-only inputs.
   - Only for non-critical display strings from a host (`read_len_prefixed_string` in `crates/rfb-protocol/src/lib.rs`), if `len > max`, the reader reads `max` bytes and drains the exact `len - max` excess via `tokio::io::copy(&mut reader.take(excess), &mut tokio::io::sink())` so stream framing stays aligned.

## Consequences

- **Positive:** Eliminates single-packet OOM aborts and TCP framing desynchronization (`RUST-08`). All five cargo-fuzz targets (`rfb_server_messages`, `rfb_client_decoder`, `rfb_handshake`, `tile_codec_decode`, `fec_multicast_ingest`) run with bounded memory.
- **Negative:** Legitimate clipboard payloads above 1 MiB or individual file chunks above 4 MiB are rejected unless chunked within the protocol limits.

## Alternatives

- **Clamp lengths with `.min(MAX)` and continue reading:** Rejected; leaves unread payload bytes in the TCP stream, causing framing desynchronization and privilege escalation (`RUST-08`).
- **Drain oversized client payloads instead of closing the connection:** Rejected for client-to-host messages; draining up to 4 GiB from a hostile or buggy client wastes host bandwidth and socket time compared to immediate disconnect.
- **Trust compressor-embedded lengths (`lz4_flex::decompress_size_prepended`):** Rejected; the 4-byte prefix inside the compressed buffer is equally attacker-controlled (`RUST-04`).
